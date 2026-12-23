//! `fractional` bucketing, bit-compatible with flagd: MurmurHash3 x86-32 over
//! the deterministic CBOR encoding of the bucketing value.

use serde_json::{Number, Value};

const MAX_WEIGHT_SUM: i64 = i32::MAX as i64;

/// `args` are already evaluated. Returns `None` when the rule cannot be
/// applied, which makes the flag serve its default variant.
pub fn fractional(args: &[Value], flag_key: &str, targeting_key: Option<&Value>) -> Option<Value> {
    let mut input = Vec::with_capacity(64);
    let buckets = match args.first()? {
        Value::Null => return None,
        Value::Array(_) => {
            let key = targeting_key?.as_str().filter(|k| !k.is_empty())?;
            head(&mut input, 4, 2);
            text(&mut input, flag_key);
            text(&mut input, key);
            args
        }
        explicit => {
            encode(&mut input, explicit);
            &args[1..]
        }
    };

    let mut total = 0i64;
    let mut weighted = Vec::with_capacity(buckets.len());
    for bucket in buckets {
        let bucket = bucket.as_array()?;
        let variant = bucket.first()?;
        if variant.is_array() || variant.is_object() {
            return None;
        }
        let weight = match bucket.get(1) {
            None | Some(Value::Null) => 1,
            Some(w) => {
                let w = w.as_f64()?;
                if w.fract() != 0.0 || w > MAX_WEIGHT_SUM as f64 {
                    return None;
                }
                (w as i64).max(0)
            }
        };
        total += weight;
        weighted.push((variant, weight as u64));
    }
    if total == 0 || total > MAX_WEIGHT_SUM {
        return None;
    }
    let position = (u64::from(murmur3_32(&input)) * total as u64) >> 32;
    let mut end = 0;
    for (variant, weight) in weighted {
        end += weight;
        if position < end {
            return Some(variant.clone());
        }
    }
    None
}

fn murmur3_32(data: &[u8]) -> u32 {
    const C1: u32 = 0xcc9e_2d51;
    const C2: u32 = 0x1b87_3593;
    let scramble = |k: u32| k.wrapping_mul(C1).rotate_left(15).wrapping_mul(C2);
    let mut hash = 0u32;
    let (chunks, tail) = data.as_chunks::<4>();
    for chunk in chunks {
        hash ^= scramble(u32::from_le_bytes(*chunk));
        hash = hash.rotate_left(13).wrapping_mul(5).wrapping_add(0xe654_6b64);
    }
    if !tail.is_empty() {
        let k = tail.iter().rev().fold(0u32, |k, b| (k << 8) | u32::from(*b));
        hash ^= scramble(k);
    }
    hash ^= data.len() as u32;
    hash ^= hash >> 16;
    hash = hash.wrapping_mul(0x85eb_ca6b);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(0xc2b2_ae35);
    hash ^ (hash >> 16)
}

/// Core deterministic CBOR (RFC 8949, section 4.2.1).
fn encode(out: &mut Vec<u8>, value: &Value) {
    match value {
        Value::Null => out.push(0xf6),
        Value::Bool(b) => out.push(if *b { 0xf5 } else { 0xf4 }),
        Value::Number(n) => number(out, n),
        Value::String(s) => text(out, s),
        Value::Array(items) => {
            head(out, 4, items.len() as u64);
            items.iter().for_each(|i| encode(out, i));
        }
        Value::Object(map) => {
            let mut entries: Vec<(Vec<u8>, &Value)> = map
                .iter()
                .map(|(k, v)| {
                    let mut key = Vec::with_capacity(k.len() + 1);
                    text(&mut key, k);
                    (key, v)
                })
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            head(out, 5, entries.len() as u64);
            for (key, value) in entries {
                out.extend(key);
                encode(out, value);
            }
        }
    }
}

fn text(out: &mut Vec<u8>, s: &str) {
    head(out, 3, s.len() as u64);
    out.extend(s.as_bytes());
}

fn head(out: &mut Vec<u8>, major: u8, n: u64) {
    let major = major << 5;
    match n {
        0..=23 => out.push(major | n as u8),
        24..=0xff => out.extend([major | 24, n as u8]),
        0x100..=0xffff => {
            out.push(major | 25);
            out.extend((n as u16).to_be_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            out.push(major | 26);
            out.extend((n as u32).to_be_bytes());
        }
        _ => {
            out.push(major | 27);
            out.extend(n.to_be_bytes());
        }
    }
}

fn number(out: &mut Vec<u8>, n: &Number) {
    if let Some(u) = n.as_u64() {
        return head(out, 0, u);
    }
    if let Some(i) = n.as_i64() {
        return head(out, 1, !(i as u64));
    }
    let f = n.as_f64().unwrap_or_default();
    if f.fract() == 0.0 {
        if (0.0..18_446_744_073_709_551_616.0).contains(&f) {
            return head(out, 0, f as u64);
        }
        if (-9_223_372_036_854_775_808.0..0.0).contains(&f) {
            return head(out, 1, !(f as i64 as u64));
        }
    }
    let single = f as f32;
    if f64::from(single) != f {
        out.push(0xfb);
        out.extend(f.to_be_bytes());
    } else if let Some(half) = to_f16(single) {
        out.push(0xf9);
        out.extend(half.to_be_bytes());
    } else {
        out.push(0xfa);
        out.extend(single.to_be_bytes());
    }
}

/// Converts to half precision when that is lossless.
fn to_f16(f: f32) -> Option<u16> {
    let bits = f.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32 - 127;
    let mantissa = bits & 0x7f_ffff;
    match exponent {
        -14..=15 if mantissa & 0x1fff == 0 => {
            Some(sign | (((exponent + 15) as u16) << 10) | (mantissa >> 13) as u16)
        }
        -24..=-15 => {
            let full = mantissa | 0x80_0000;
            let shift = (-exponent - 1) as u32;
            (full & ((1 << shift) - 1) == 0).then(|| sign | (full >> shift) as u16)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn murmur_reference_vectors() {
        assert_eq!(murmur3_32(b""), 0);
        assert_eq!(murmur3_32(b"test"), 0xba6b_d213);
        assert_eq!(murmur3_32(b"Hello, world!"), 0xc036_3e43);
        assert_eq!(murmur3_32(b"The quick brown fox jumps over the lazy dog"), 0x2e4f_f723);
    }

    #[test]
    fn cbor_rfc8949_vectors() {
        let cases = [
            (json!(0), "00"),
            (json!(1000000), "1a000f4240"),
            (json!(-1), "20"),
            (json!(-1000), "3903e7"),
            (json!(1.5), "f93e00"),
            (json!(1.1), "fb3ff199999999999a"),
            (json!(5.960464477539063e-8), "f90001"),
            (json!(0.00006103515625), "f90400"),
            (json!(-4.1), "fbc010666666666666"),
            (json!(100000.5), "fa47c35040"),
            (json!(10.0), "0a"),
            (json!("IETF"), "6449455446"),
            (json!([1, [2, 3]]), "8201820203"),
            (json!({"b": [2, 3], "a": 1}), "a26161016162820203"),
        ];
        for (value, expected) in cases {
            let mut out = Vec::new();
            encode(&mut out, &value);
            let hex: String = out.iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(hex, expected, "{value}");
        }
    }

    #[test]
    fn increasing_a_rollout_never_removes_users() {
        let split = |user: &str, on: u32| {
            let args = [json!(["on", on]), json!(["off", 100_000 - on])];
            fractional(&args, "flag", Some(&json!(user))).unwrap()
        };
        let mut enabled = 0;
        for i in 0..10_000 {
            let user = format!("user-{i}");
            if split(&user, 10_000) == "on" {
                enabled += 1;
                assert_eq!(split(&user, 25_000), "on");
            }
        }
        assert!((900..1100).contains(&enabled), "10% rollout reached {enabled} of 10000");
    }
}
