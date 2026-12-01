//! Checksum and CRC algorithms supported by device module v0 templates.
//!
//! All algorithms operate over a half-open byte range `[start, end)` of a
//! rendered, padded report buffer and write the computed value at `at`
//! (`[at, at + 1]` big-endian for `crc16_ccitt`).

use serde::{Deserialize, Serialize};

use super::ModuleError;

/// Named checksum algorithms supported in module schema v0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChecksumAlgo {
    /// Wrapping 8-bit sum of bytes modulo 256.
    Sum8,
    /// Bitwise XOR of all bytes in the range.
    Xor8,
    /// CRC-8/SMBUS (poly `0x07`, init `0x00`, refin `false`, refout `false`, xorout `0x00`).
    Crc8,
    /// CRC-16/CCITT-FALSE (poly `0x1021`, init `0xFFFF`, refin `false`, refout `false`, xorout `0x0000`),
    /// written big-endian at `[at, at + 1]`.
    Crc16Ccitt,
}

impl ChecksumAlgo {
    /// Width of the written checksum in bytes (`1` for 8-bit algorithms, `2` for `crc16_ccitt`).
    pub fn byte_len(self) -> usize {
        match self {
            Self::Sum8 | Self::Xor8 | Self::Crc8 => 1,
            Self::Crc16Ccitt => 2,
        }
    }
}

/// Declarative checksum specification attached to a `send` operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChecksumSpec {
    pub algo: ChecksumAlgo,
    /// Half-open byte range `[start, end)` covered by the checksum.
    pub range: [usize; 2],
    /// Destination byte offset where the checksum is written.
    pub at: usize,
}

/// Compute the 8-bit wrapping sum (modulo 256) of `data`.
pub fn sum8(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |acc, &b| acc.wrapping_add(b))
}

/// Compute the 8-bit XOR fold of `data`.
pub fn xor8(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |acc, &b| acc ^ b)
}

/// Compute CRC-8/SMBUS (poly `0x07`, init `0x00`, non-reflected, xorout `0x00`).
pub fn crc8(data: &[u8]) -> u8 {
    let mut crc: u8 = 0x00;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            if (crc & 0x80) != 0 {
                crc = (crc << 1) ^ 0x07;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Compute CRC-16/CCITT-FALSE (poly `0x1021`, init `0xFFFF`, non-reflected, xorout `0x0000`).
pub fn crc16_ccitt(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Validate a [`ChecksumSpec`] against a report buffer length.
pub fn validate_spec(spec: &ChecksumSpec, report_length: usize) -> Result<(), ModuleError> {
    let [start, end] = spec.range;
    if start >= end {
        return Err(ModuleError::Validation(format!(
            "checksum range [{start}, {end}) must have start < end"
        )));
    }
    if end > report_length {
        return Err(ModuleError::Validation(format!(
            "checksum range [{start}, {end}) exceeds report_length {report_length}"
        )));
    }
    let write_end = spec.at.checked_add(spec.algo.byte_len()).ok_or_else(|| {
        ModuleError::Validation(format!("checksum offset {} overflows usize", spec.at))
    })?;
    if write_end > report_length {
        return Err(ModuleError::Validation(format!(
            "checksum write at {}..{} exceeds report_length {report_length}",
            spec.at, write_end
        )));
    }
    Ok(())
}

/// Compute and write the checksum declared by `spec` into `buf` in place.
pub fn apply(buf: &mut [u8], spec: &ChecksumSpec) -> Result<(), ModuleError> {
    validate_spec(spec, buf.len())?;
    let [start, end] = spec.range;
    let slice = &buf[start..end];
    match spec.algo {
        ChecksumAlgo::Sum8 => {
            buf[spec.at] = sum8(slice);
        }
        ChecksumAlgo::Xor8 => {
            buf[spec.at] = xor8(slice);
        }
        ChecksumAlgo::Crc8 => {
            buf[spec.at] = crc8(slice);
        }
        ChecksumAlgo::Crc16Ccitt => {
            let [hi, lo] = crc16_ccitt(slice).to_be_bytes();
            buf[spec.at] = hi;
            buf[spec.at + 1] = lo;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHECK_VECTOR: &[u8] = b"123456789";

    #[test]
    fn sum8_matches_known_vectors() {
        assert_eq!(sum8(&[]), 0x00);
        assert_eq!(sum8(&[0xFF, 0x02]), 0x01);
        // sum(0x31..=0x39) = 477 = 0x1DD -> 0xDD
        assert_eq!(sum8(CHECK_VECTOR), 0xDD);
    }

    #[test]
    fn xor8_matches_known_vectors() {
        assert_eq!(xor8(&[]), 0x00);
        assert_eq!(xor8(&[0xAA, 0x55]), 0xFF);
        assert_eq!(xor8(CHECK_VECTOR), 0x31);
    }

    #[test]
    fn crc8_smbus_matches_standard_check_vector() {
        assert_eq!(crc8(&[]), 0x00);
        assert_eq!(crc8(CHECK_VECTOR), 0xF4);
    }

    #[test]
    fn crc16_ccitt_false_matches_standard_check_vector() {
        assert_eq!(crc16_ccitt(&[]), 0xFFFF);
        assert_eq!(crc16_ccitt(CHECK_VECTOR), 0x29B1);
    }

    #[test]
    fn apply_writes_checksum_in_place_and_validates_bounds() {
        let mut buf = [0u8; 11];
        buf[..9].copy_from_slice(CHECK_VECTOR);

        apply(
            &mut buf,
            &ChecksumSpec {
                algo: ChecksumAlgo::Crc16Ccitt,
                range: [0, 9],
                at: 9,
            },
        )
        .unwrap();
        assert_eq!(&buf[9..11], &[0x29, 0xB1]);

        let mut buf8 = [0u8; 10];
        buf8[..9].copy_from_slice(CHECK_VECTOR);
        apply(
            &mut buf8,
            &ChecksumSpec {
                algo: ChecksumAlgo::Crc8,
                range: [0, 9],
                at: 9,
            },
        )
        .unwrap();
        assert_eq!(buf8[9], 0xF4);

        // Out-of-bounds write for 2-byte CRC16 at index 9 of a 10-byte buffer.
        assert!(
            apply(
                &mut buf8,
                &ChecksumSpec {
                    algo: ChecksumAlgo::Crc16Ccitt,
                    range: [0, 9],
                    at: 9,
                }
            )
            .is_err()
        );

        // Empty/inverted range rejected.
        assert!(
            apply(
                &mut buf8,
                &ChecksumSpec {
                    algo: ChecksumAlgo::Sum8,
                    range: [5, 5],
                    at: 9,
                }
            )
            .is_err()
        );
    }
}
