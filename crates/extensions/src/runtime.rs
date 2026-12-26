use crate::{Error, ExtensionKind, Invocation, MAX_IO_BYTES, MAX_MODULE_BYTES, Output, Package};
use wasmi::{
	Config, EnforcedLimits, Engine, ExternType, FuncType, Instance, Linker, Module, Store,
	StoreLimits, StoreLimitsBuilder, TrapCode, ValType,
};

use std::{
	collections::VecDeque,
	sync::{Arc, Mutex, OnceLock},
};

const MEMORY_BYTES: usize = 16 * 1024 * 1024;
const FUEL: u64 = 10_000_000;
const MAX_CACHED_MODULES: usize = 8;
const MAX_CACHED_WASM_BYTES: usize = 4 * 1024 * 1024;

struct CachedModule {
	bytes: Arc<[u8]>,
	module: Module,
}

#[derive(Default)]
struct ModuleCache {
	entries: VecDeque<CachedModule>,
	bytes: usize,
}

fn shared_engine() -> &'static Engine {
	static ENGINE: OnceLock<Engine> = OnceLock::new();
	ENGINE.get_or_init(|| {
		let mut config = Config::default();
		config
			.consume_fuel(true)
			.allow_start_fn(false)
			.ignore_custom_sections(true)
			.set_max_recursion_depth(128)
			.set_min_stack_height(4096)
			.set_max_stack_height(256 * 1024)
			.set_max_cached_stacks(0)
			.enforced_limits(EnforcedLimits::strict());
		Engine::new(&config)
	})
}

fn compile_module(engine: &Engine, bytes: &[u8]) -> Result<Module, Error> {
	if bytes.len() > MAX_MODULE_BYTES {
		return Err(Error::Limit);
	}
	let module = Module::new(engine, bytes).map_err(|_| Error::Module)?;
	if module.imports().next().is_some() {
		return Err(Error::Module);
	}
	if !matches!(module.get_export("memory"), Some(ExternType::Memory(_)))
		|| !matches!(module.get_export("serein_alloc"), Some(ExternType::Func(ty)) if ty == FuncType::new([ValType::I32], [ValType::I32]))
		|| !matches!(module.get_export("serein_invoke"), Some(ExternType::Func(ty)) if ty == FuncType::new([ValType::I32, ValType::I32], [ValType::I64]))
	{
		return Err(Error::Module);
	}
	Ok(module)
}

fn shared_cache() -> &'static Mutex<ModuleCache> {
	static CACHE: OnceLock<Mutex<ModuleCache>> = OnceLock::new();
	CACHE.get_or_init(|| Mutex::new(ModuleCache::default()))
}

fn cached_module(engine: &Engine, bytes: &[u8]) -> Result<Module, Error> {
	if bytes.len() > MAX_MODULE_BYTES {
		return Err(Error::Limit);
	}
	let cache = shared_cache();
	if let Ok(mut guard) = cache.lock()
		&& let Some(pos) = guard
			.entries
			.iter()
			.position(|entry| entry.bytes.as_ref() == bytes)
	{
		let entry = guard.entries.remove(pos).unwrap();
		let compiled = entry.module.clone();
		guard.entries.push_back(entry);
		return Ok(compiled);
	}
	let compiled = compile_module(engine, bytes)?;
	if bytes.len() <= MAX_CACHED_WASM_BYTES
		&& let Ok(mut guard) = cache.lock()
		&& !guard
			.entries
			.iter()
			.any(|entry| entry.bytes.as_ref() == bytes)
	{
		while guard.entries.len() >= MAX_CACHED_MODULES
			|| guard.bytes + bytes.len() > MAX_CACHED_WASM_BYTES
		{
			let Some(evicted) = guard.entries.pop_front() else {
				break;
			};
			guard.bytes = guard.bytes.saturating_sub(evicted.bytes.len());
		}
		guard.bytes += bytes.len();
		guard.entries.push_back(CachedModule {
			bytes: Arc::from(bytes),
			module: compiled.clone(),
		});
	}
	Ok(compiled)
}

pub(crate) fn validate_module(bytes: &[u8]) -> Result<(), Error> {
	let engine = shared_engine();
	let module = compile_module(engine, bytes)?;
	instantiate(engine, &module).map(|_| ())
}

// Classify only engine-owned codes: never surface Wasm-provided text or input/output bytes.
fn execution_error(error: wasmi::Error) -> Error {
	match error.as_trap_code() {
		Some(TrapCode::OutOfFuel) => Error::Fuel,
		Some(TrapCode::GrowthOperationLimited | TrapCode::OutOfSystemMemory) => Error::Memory,
		Some(TrapCode::StackOverflow) => Error::Stack,
		Some(_) => Error::Trap,
		None => match error.kind() {
			wasmi::errors::ErrorKind::Memory(_) | wasmi::errors::ErrorKind::Table(_) => {
				Error::Memory
			}
			_ => Error::Execution,
		},
	}
}

fn instantiate(engine: &Engine, module: &Module) -> Result<(Store<StoreLimits>, Instance), Error> {
	let limits = StoreLimitsBuilder::new()
		.memory_size(MEMORY_BYTES)
		.memories(1)
		.tables(1)
		.table_elements(4096)
		.instances(1)
		.trap_on_grow_failure(true)
		.build();
	let mut store = Store::new(engine, limits);
	store.limiter(|limits| limits);
	store.set_fuel(FUEL).map_err(|_| Error::Execution)?;
	let instance = Linker::new(engine)
		.instantiate_and_start(&mut store, module)
		.map_err(execution_error)?;
	Ok((store, instance))
}

/// Execute once, on the host worker. All Wasm state is dropped before returning.
/// ABI: `serein_alloc(i32) -> i32`, `serein_invoke(i32, i32) -> i64`.
/// The result packs the output pointer in its high 32 bits and byte length in its low 32 bits.
pub fn invoke(package: &Package, input: &Invocation) -> Result<Output, Error> {
	if package.manifest.kind != ExtensionKind::Plugin || package.theme.is_some() {
		return Err(Error::Invalid);
	}
	package.manifest.validate()?;
	input
		.validate(&package.manifest)
		.map_err(|error| match error {
			Error::Invalid => Error::Input,
			Error::Limit => Error::InputLimit,
			other => other,
		})?;
	#[derive(serde::Serialize)]
	struct HostInvocation<'a> {
		#[serde(flatten)]
		input: &'a Invocation,
		host: crate::HostInfo,
	}
	let bytes = serde_json::to_vec(&HostInvocation {
		input,
		host: crate::HostInfo::current(),
	})
	.map_err(|_| Error::Input)?;
	if bytes.len() > MAX_IO_BYTES {
		return Err(Error::InputLimit);
	}
	let engine = shared_engine();
	let module = cached_module(engine, &package.wasm)?;
	let (mut store, instance) = instantiate(engine, &module)?;
	let memory = instance.get_memory(&store, "memory").ok_or(Error::Module)?;
	let alloc = instance
		.get_typed_func::<i32, i32>(&store, "serein_alloc")
		.map_err(|_| Error::Module)?;
	let run = instance
		.get_typed_func::<(i32, i32), i64>(&store, "serein_invoke")
		.map_err(|_| Error::Module)?;
	let pointer = alloc
		.call(&mut store, bytes.len() as i32)
		.map_err(execution_error)?;
	if pointer == 0 {
		return Err(Error::Memory);
	}
	memory
		.write(&mut store, pointer as u32 as usize, &bytes)
		.map_err(|_| Error::Trap)?;
	let packed = run
		.call(&mut store, (pointer, bytes.len() as i32))
		.map_err(execution_error)? as u64;
	let length = packed as u32 as usize;
	if length == 0 {
		return Err(Error::Handler);
	}
	if length > MAX_IO_BYTES {
		return Err(Error::OutputLimit);
	}
	let mut bytes = vec![0; length];
	memory
		.read(&store, (packed >> 32) as usize, &mut bytes)
		.map_err(|_| Error::Output)?;
	let output: Output = serde_json::from_slice(&bytes).map_err(|_| Error::Output)?;
	output
		.validate(&package.manifest, input)
		.map_err(|error| match error {
			Error::Limit => Error::OutputLimit,
			Error::Invalid => Error::Output,
			other => other,
		})?;
	Ok(output)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn validate_module_does_not_populate_shared_module_cache() {
		let bytes = wat::parse_str(
			r#"(module
				(memory (export "memory") 1)
				(func (export "serein_alloc") (param i32) (result i32) i32.const 1024)
				(func (export "serein_invoke") (param i32 i32) (result i64) i64.const 42)
			)"#,
		)
		.unwrap();
		validate_module(&bytes).unwrap();
		assert!(
			!shared_cache()
				.lock()
				.unwrap()
				.entries
				.iter()
				.any(|entry| entry.bytes.as_ref() == bytes.as_slice())
		);
	}
}
