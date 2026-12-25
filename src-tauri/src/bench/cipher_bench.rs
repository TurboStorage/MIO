//! Disposable data only. The benchmark never provisions a volume, exports keys,
//! opens user data, or estimates inline SSD controller encryption speed.
use super::{BenchConfig, BenchTarget, TestSpec};
use aes::{cipher::KeyInit, Aes128, Aes256};
use ring::{
    aead,
    rand::{SecureRandom, SystemRandom},
};
use xts_mode::{get_tweak_default, Xts128};

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Suite {
    Xts128,
    Xts256,
    Gcm128,
    Gcm256,
    ChaCha20Poly1305,
}

pub(super) fn refusal(t: &TestSpec, c: &BenchConfig, raw: bool) -> Option<&'static str> {
    if raw
        || matches!(
            c.target,
            Some(BenchTarget::ExistingFile { .. } | BenchTarget::Physical { .. })
        )
        || c.verify.is_on()
        || c.pts.is_some()
        || c.sweep.is_some()
        || c.sprandom
        || c.burst_protocol
        || !c.sync_q1
        || !c.unbuffered
        || c.pattern != "random"
        || t.qd != 1
        || t.threads != 1
        || t.read_pct != 0
        || t.bs < 4096
        || t.bs % 4096 != 0
        || t.align.is_some_and(|a| a == 0 || a % 4096 != 0)
        || t.streams.is_some()
        || t.dist.is_some()
        || t.refill_pct.is_some()
        || t.size_mix.is_some()
        || t.dedupe_pct.is_some()
        || t.compress_pct.is_some()
        || t.replay_trace.is_some()
        || t.record_trace.is_some()
        || t.effective_trim_space_pct().is_some()
        || t.effective_trim_io_pct().is_some()
        || t.mmap_read
        || t.gpu_direct
        || t.qd1_probe
        || t.file_count.unwrap_or(1) != 1
        || t.shared_qd.is_some()
        || t.rate_iops.is_some()
        || t.rate_mbps.is_some()
        || t.think_us.is_some()
        || t.burst.is_some()
    {
        return Some("Host encryption requires a new direct-I/O test file, random data, one blocking QD1 writer and fixed 4 KiB-aligned requests. Disable verify, pacing, custom patterns, replay, sweeps and TRIM.");
    }
    None
}

pub(super) enum Transform {
    Small(Box<Xts128<Aes128>>),
    Large(Box<Xts128<Aes256>>),
    Record(aead::LessSafeKey, u64),
}

impl Transform {
    pub(super) fn new(suite: Suite) -> Result<Self, &'static str> {
        let mut key = [0u8; 64];
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| "No random key available")?;
        let bad = "Invalid cipher key size";
        Ok(match suite {
            Suite::Xts128 => Self::Small(Box::new(Xts128::new(
                Aes128::new_from_slice(&key[..16]).map_err(|_| bad)?,
                Aes128::new_from_slice(&key[16..32]).map_err(|_| bad)?,
            ))),
            Suite::Xts256 => Self::Large(Box::new(Xts128::new(
                Aes256::new_from_slice(&key[..32]).map_err(|_| bad)?,
                Aes256::new_from_slice(&key[32..]).map_err(|_| bad)?,
            ))),
            _ => {
                let alg = match suite {
                    Suite::Gcm128 => &aead::AES_128_GCM,
                    Suite::Gcm256 => &aead::AES_256_GCM,
                    _ => &aead::CHACHA20_POLY1305,
                };
                let k = aead::UnboundKey::new(alg, &key[..alg.key_len()]).map_err(|_| bad)?;
                Self::Record(aead::LessSafeKey::new(k), 0)
            }
        })
    }

    pub(super) fn apply(&mut self, data: &mut [u8], offset: u64) -> Result<(), ()> {
        if data.is_empty() || data.len() % 4096 != 0 || offset % 4096 != 0 {
            return Err(());
        }
        let first = u128::from(offset / 4096);
        match self {
            Self::Small(c) => c.encrypt_area(data, 4096, first, get_tweak_default),
            Self::Large(c) => c.encrypt_area(data, 4096, first, get_tweak_default),
            Self::Record(key, counter) => {
                // One request = one record. Store its nonce and tag inside the fixed request size.
                *counter = counter.checked_add(1).ok_or(())?;
                let mut nonce = [0u8; 12];
                nonce[4..].copy_from_slice(&counter.to_be_bytes());
                let (body, tail) = data.split_at_mut(data.len() - 28);
                let tag = key
                    .seal_in_place_separate_tag(
                        aead::Nonce::assume_unique_for_key(nonce),
                        aead::Aad::from(offset.to_le_bytes()),
                        body,
                    )
                    .map_err(|_| ())?;
                tail[..12].copy_from_slice(&nonce);
                tail[12..].copy_from_slice(tag.as_ref());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_ciphers_round_trip_and_use_distinct_records() {
        for s in [
            Suite::Xts128,
            Suite::Xts256,
            Suite::Gcm128,
            Suite::Gcm256,
            Suite::ChaCha20Poly1305,
        ] {
            let mut transform = Transform::new(s).unwrap();
            let mut data = vec![41u8; 8192];
            transform.apply(&mut data, 4096).unwrap();
            assert_ne!(&data[..4096], &data[4096..]);
            let mut again = vec![41u8; 8192];
            transform.apply(&mut again, 4096).unwrap();
            match transform {
                Transform::Small(c) => c.decrypt_area(&mut data, 4096, 1, get_tweak_default),
                Transform::Large(c) => c.decrypt_area(&mut data, 4096, 1, get_tweak_default),
                Transform::Record(k, _) => {
                    assert_ne!(data, again);
                    let end = data.len() - 28;
                    let nonce =
                        aead::Nonce::try_assume_unique_for_key(&data[end..end + 12]).unwrap();
                    data.drain(end..end + 12);
                    let decoded = k
                        .open_in_place(nonce, aead::Aad::from(4096u64.to_le_bytes()), &mut data)
                        .unwrap();
                    assert!(decoded.iter().all(|b| *b == 41));
                    continue;
                }
            }
            assert!(data.iter().all(|b| *b == 41));
        }
    }

    #[test]
    fn only_disposable_direct_writes() {
        let c = BenchConfig {
            size_mb: 8,
            pattern: "random".into(),
            unbuffered: true,
            sync_q1: true,
            ..Default::default()
        };
        let t = TestSpec {
            bs: 4096,
            qd: 1,
            threads: 1,
            cipher: Some(Suite::Xts256),
            ..Default::default()
        };
        assert!(refusal(&t, &c, false).is_none());
        assert!(refusal(&t, &c, true).is_some());
        assert!(refusal(
            &TestSpec {
                read_pct: 100,
                ..t.clone()
            },
            &c,
            false
        )
        .is_some());
        assert!(refusal(&TestSpec { bs: 512, ..t }, &c, false).is_some());
    }
}
