//! The event ledger's lines, as the metrics store's `events` table holds them.

use serde_json::Value;

use super::js;

/// One ledger line as a row: its id, its moment in seconds, its type, its repo and the line
/// itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventRow {
    pub id: String,
    pub ts: i64,
    pub kind: String,
    pub repo: Option<String>,
    pub data: String,
}

/// The row of one ledger line; None for a line that is no event: no JSON object, or one with no
/// readable `ts` or no `type`. Its id is the bun tool's, `Bun.hash(line).toString(16)`, so
/// a line it already copied is the same row.
pub fn event_row(line: &str) -> Option<EventRow> {
    if line.trim().is_empty() {
        return None;
    }
    let event: Value = serde_json::from_str(line).ok()?;
    let ts = js::seconds(js::date_ms(js::text(&event, "ts")?)?);
    let kind = js::text(&event, "type").filter(|kind| !kind.is_empty())?;
    Some(EventRow {
        id: format!("{:x}", bun_hash(line.as_bytes())),
        ts,
        kind: kind.to_owned(),
        repo: js::text(&event, "repo").map(str::to_owned),
        data: line.to_owned(),
    })
}

const SECRET: [u64; 4] = [
    0xa076_1d64_78bd_642f,
    0xe703_7ed1_a0b4_28db,
    0x8ebc_6af0_9c88_c6e3,
    0x5899_65cc_7537_4cc3,
];

/// `Bun.hash`: Zig's `std.hash.Wyhash` with seed 0, over the UTF-8 bytes.
pub fn bun_hash(input: &[u8]) -> u64 {
    let seed = 0u64;
    let mut state = [seed ^ mix(seed ^ SECRET[0], SECRET[1]); 3];
    let (a, b);
    if input.len() <= 16 {
        (a, b) = small_key(input);
    } else {
        let mut i = 0;
        if input.len() >= 48 {
            while i + 48 < input.len() {
                for (lane, s) in state.iter_mut().enumerate() {
                    let x = read8(input, i + 16 * lane);
                    let y = read8(input, i + 16 * lane + 8);
                    *s = mix(x ^ SECRET[lane + 1], y ^ *s);
                }
                i += 48;
            }
            state[0] ^= state[1] ^ state[2];
        }
        let rest = &input[i..];
        let mut j = 0;
        while j + 16 < rest.len() {
            state[0] = mix(read8(rest, j) ^ SECRET[1], read8(rest, j + 8) ^ state[0]);
            j += 16;
        }
        a = read8(input, input.len() - 16);
        b = read8(input, input.len() - 8);
    }
    let (a, b) = mum(a ^ SECRET[1], b ^ state[0]);
    mix(a ^ SECRET[0] ^ input.len() as u64, b ^ SECRET[1])
}

fn small_key(input: &[u8]) -> (u64, u64) {
    let len = input.len();
    if len >= 4 {
        let end = len - 4;
        let quarter = (len >> 3) << 2;
        (
            (read4(input, 0) << 32) | read4(input, quarter),
            (read4(input, end) << 32) | read4(input, end - quarter),
        )
    } else if len > 0 {
        let a = (u64::from(input[0]) << 16)
            | (u64::from(input[len >> 1]) << 8)
            | u64::from(input[len - 1]);
        (a, 0)
    } else {
        (0, 0)
    }
}

fn read8(data: &[u8], at: usize) -> u64 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&data[at..at + 8]);
    u64::from_le_bytes(bytes)
}

fn read4(data: &[u8], at: usize) -> u64 {
    let mut bytes = [0u8; 4];
    bytes.copy_from_slice(&data[at..at + 4]);
    u64::from(u32::from_le_bytes(bytes))
}

fn mum(a: u64, b: u64) -> (u64, u64) {
    let x = u128::from(a) * u128::from(b);
    (x as u64, (x >> 64) as u64)
}

fn mix(a: u64, b: u64) -> u64 {
    let (a, b) = mum(a, b);
    a ^ b
}
