//! Offline release component timings for READY and READY_SUPPLEMENTAL projections.
//! Build with `cargo test --release --locked -p discord-protocol --test ready_bench --no-run`,
//! then run each ignored test in the produced executable with `--ignored --nocapture --test-threads=1`.
use discord_protocol::{permissions, ready};
use model::Id;
use serde_json::json;
use std::{hint::black_box, time::Instant};

fn build_ready_fixture(guild_count: u64, channels_per_guild: u64, roles_per_guild: u64) -> Vec<u8> {
	let guilds: Vec<_> = (1..=guild_count)
		.map(|g| {
			json!({
				"id": g.to_string(),
				"owner_id": if g % 5 == 0 { "9" } else { "999" },
				"name": format!("Synthetic Server {g}"),
				"icon": "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4",
				"banner": "b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5",
				"features": if g % 2 == 0 {
					json!(["GUILD_ONBOARDING", "COMMUNITY", "NEWS", "ANIMATED_ICON"])
				} else {
					json!(["MEMBER_VERIFICATION_GATE_ENABLED", "COMMUNITY"])
				},
				"roles": (0..roles_per_guild).map(|r| json!({
					"id": (g * 1000 + r).to_string(),
					"name": format!("Role {r}"),
					"permissions": if r == 0 { "1071698660929" } else { "37080128" },
					"color": (r as u32) * 1234,
					"position": r as i32,
					"hoist": r % 3 == 0,
				})).collect::<Vec<_>>(),
				"channels": (1..=channels_per_guild).map(|c| json!({
					"id": (g * 10000 + c).to_string(),
					"guild_id": g.to_string(),
					"type": if c % 7 == 0 { 2 } else { 0 },
					"name": format!("channel-{c}"),
					"position": c as i32,
					"topic": "Synthetic channel topic text for realistic READY payload sizing",
					"permission_overwrites": (0..6u64).map(|o| json!({
						"id": if o == 5 { "9".to_owned() } else { (g * 1000 + o).to_string() },
						"type": if o == 5 { 1 } else { 0 },
						"allow": "37080128",
						"deny": "1024",
					})).collect::<Vec<_>>()
				})).collect::<Vec<_>>(),
				"members": (0..12u64).map(|m| json!({
					"user": {
						"id": if m == 0 { "9".to_owned() } else { (100_000 + g * 20 + m).to_string() },
						"username": format!("member{m}")
					},
					"roles": [(g * 1000 + 1).to_string(), (g * 1000 + 2).to_string()],
					"pending": m == 0 && g % 4 == 0,
					"flags": 2,
				})).collect::<Vec<_>>(),
				"emojis": (1..=8u64).map(|e| json!({
					"id": (g * 100 + e).to_string(),
					"name": format!("emoji_{e}"),
				})).collect::<Vec<_>>(),
			})
		})
		.collect();
	let merged_members: Vec<_> = (1..=guild_count)
		.map(|g| {
			json!([
				{
					"user_id": "9",
					"roles": [(g * 1000 + 1).to_string(), (g * 1000 + 2).to_string()],
					"pending": g % 4 == 0,
					"flags": 2
				},
				{
					"user_id": "8888",
					"roles": [(g * 1000 + 3).to_string()]
				}
			])
		})
		.collect();
	serde_json::to_vec(&json!({
		"user": {"id": "9", "username": "Owner"},
		"session_id": "synthetic-bench-session",
		"resume_gateway_url": "wss://gateway.discord.gg/",
		"guilds": guilds,
		"merged_members": merged_members,
	}))
	.unwrap()
}

fn build_supplemental_fixture(guild_count: u64, members_per_guild: u64) -> Vec<u8> {
	let guilds: Vec<_> = (1..=guild_count)
		.map(|g| {
			json!({
				"id": g.to_string(),
				"members": (0..members_per_guild).map(|m| json!({
					"user": {
						"id": if m == 0 { "9".to_owned() } else { (200_000 + g * 100 + m).to_string() },
						"username": format!("voice{m}")
					},
					"roles": [(g * 1000 + 1).to_string()],
					"nick": format!("Nick {m}"),
				})).collect::<Vec<_>>(),
				"voice_states": [],
			})
		})
		.collect();
	let merged_members: Vec<_> = (1..=guild_count)
		.map(|g| {
			(0..members_per_guild)
				.map(|m| {
					json!({
						"user_id": if m == 0 { "9".to_owned() } else { (300_000 + g * 100 + m).to_string() },
						"roles": [(g * 1000 + 1).to_string(), (g * 1000 + 2).to_string()],
						"nick": format!("Merged {m}"),
					})
				})
				.collect::<Vec<_>>()
		})
		.collect();
	serde_json::to_vec(&json!({
		"guilds": guilds,
		"merged_members": merged_members,
	}))
	.unwrap()
}

fn stats(mut samples: Vec<f64>) -> (f64, f64, f64) {
	samples.sort_by(f64::total_cmp);
	(
		samples[samples.len() / 2],
		samples[0],
		samples[samples.len() - 1],
	)
}

#[test]
#[ignore = "release component benchmark; alternating legacy multi-pass vs single-pass READY decode"]
fn ready_projection_compare() {
	let ready_bytes = build_ready_fixture(100, 40, 20);
	println!(
		"READY fixture: {} bytes ({:.2} MiB)",
		ready_bytes.len(),
		ready_bytes.len() as f64 / (1024.0 * 1024.0)
	);
	// Warmup
	{
		let env = ready::decode(&ready_bytes).unwrap();
		black_box((
			env.permissions().unwrap(),
			env.onboarding(),
			env.navigation().unwrap(),
		));
		let env = ready::decode(&ready_bytes).unwrap();
		black_box(env.project().unwrap());
	}
	let n = 15;
	let mut legacy = Vec::with_capacity(n);
	let mut single = Vec::with_capacity(n);
	for i in 0..n {
		if i % 2 == 0 {
			let start = Instant::now();
			let env = ready::decode(black_box(&ready_bytes)).unwrap();
			black_box((
				env.permissions().unwrap(),
				env.onboarding(),
				env.navigation().unwrap(),
			));
			legacy.push(start.elapsed().as_secs_f64() * 1000.0);

			let start = Instant::now();
			let env = ready::decode(black_box(&ready_bytes)).unwrap();
			black_box(env.project().unwrap());
			single.push(start.elapsed().as_secs_f64() * 1000.0);
		} else {
			let start = Instant::now();
			let env = ready::decode(black_box(&ready_bytes)).unwrap();
			black_box(env.project().unwrap());
			single.push(start.elapsed().as_secs_f64() * 1000.0);

			let start = Instant::now();
			let env = ready::decode(black_box(&ready_bytes)).unwrap();
			black_box((
				env.permissions().unwrap(),
				env.onboarding(),
				env.navigation().unwrap(),
			));
			legacy.push(start.elapsed().as_secs_f64() * 1000.0);
		}
	}
	let (lm, llo, lhi) = stats(legacy);
	let (sm, slo, shi) = stats(single);
	println!(
		"ready_projection (n={n}): legacy = {lm:.3} ms ({llo:.3}..{lhi:.3}) -> single_pass = {sm:.3} ms ({slo:.3}..{shi:.3}) | delta = {:.3} ms ({:+.1}%, {:.2}x)",
		sm - lm,
		(sm - lm) / lm * 100.0,
		lm / sm,
	);
}

#[test]
#[ignore = "release component benchmark; alternating legacy vs single-pass READY_SUPPLEMENTAL decode"]
fn supplemental_projection_compare() {
	let supp_bytes = build_supplemental_fixture(100, 20);
	println!(
		"READY_SUPPLEMENTAL fixture: {} bytes ({:.2} MiB)",
		supp_bytes.len(),
		supp_bytes.len() as f64 / (1024.0 * 1024.0)
	);
	// Warmup
	{
		black_box((
			ready::supplemental(&supp_bytes).unwrap(),
			permissions::supplemental(&supp_bytes, Id(9)).unwrap(),
		));
		black_box(ready::supplemental_with_permissions(&supp_bytes, Some(Id(9))).unwrap());
	}
	let n = 15;
	let mut legacy = Vec::with_capacity(n);
	let mut single = Vec::with_capacity(n);
	for i in 0..n {
		if i % 2 == 0 {
			let start = Instant::now();
			black_box((
				ready::supplemental(black_box(&supp_bytes)).unwrap(),
				permissions::supplemental(black_box(&supp_bytes), Id(9)).unwrap(),
			));
			legacy.push(start.elapsed().as_secs_f64() * 1000.0);

			let start = Instant::now();
			black_box(
				ready::supplemental_with_permissions(black_box(&supp_bytes), Some(Id(9))).unwrap(),
			);
			single.push(start.elapsed().as_secs_f64() * 1000.0);
		} else {
			let start = Instant::now();
			black_box(
				ready::supplemental_with_permissions(black_box(&supp_bytes), Some(Id(9))).unwrap(),
			);
			single.push(start.elapsed().as_secs_f64() * 1000.0);

			let start = Instant::now();
			black_box((
				ready::supplemental(black_box(&supp_bytes)).unwrap(),
				permissions::supplemental(black_box(&supp_bytes), Id(9)).unwrap(),
			));
			legacy.push(start.elapsed().as_secs_f64() * 1000.0);
		}
	}
	let (lm, llo, lhi) = stats(legacy);
	let (sm, slo, shi) = stats(single);
	println!(
		"supplemental_projection (n={n}): legacy = {lm:.3} ms ({llo:.3}..{lhi:.3}) -> single_pass = {sm:.3} ms ({slo:.3}..{shi:.3}) | delta = {:.3} ms ({:+.1}%, {:.2}x)",
		sm - lm,
		(sm - lm) / lm * 100.0,
		lm / sm,
	);
}
