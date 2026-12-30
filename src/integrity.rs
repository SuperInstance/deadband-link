//! Frame integrity: a CRC-16 trailer and a checked frame decoder.
//!
//! A radio link flips bits. Without a tag on the frame, a corrupted
//! payload decodes as a perfectly valid — but wrong — reading, and the
//! receiver cannot tell the difference (outside-builder finding ob-04
//! F5). Every frame this crate packs therefore ends with a trailer:
//!
//! ```text
//! [epoch_lo: u8][count: u8][record ...][epoch: u32 LE][crc16: u16 LE]
//! ```
//!
//! The trailing `crc16` is a CRC-16/CCITT-FALSE over every byte of the
//! frame *except the CRC field itself* — header, records and the full
//! 32-bit epoch are all covered. A single flipped bit anywhere in the
//! frame makes [`verify_frame`] (and [`decode_frame`]) reject it.
//!
//! This is an *integrity* tag, not an authenticity tag: it detects
//! corruption, it does not stop an attacker from forging a frame with a
//! valid CRC. If the transport can be tampered with, put an
//! authenticated layer under this crate.
//!
//! [design] The trailer costs 6 bytes of an 80-byte MTU. At that MTU it
//! also costs one 13-byte record per frame (6 -> 5): the trailer is
//! reserved before records are chosen, so a frame never overflows.

use crate::record::{Record, FRAME_HEADER, FRAME_TRAILER};

/// Bytes taken by the CRC-16 field at the end of a frame.
pub const CRC_LEN: usize = 2;

/// CRC-16/CCITT-FALSE (polynomial `0x1021`, init `0xFFFF`, no bit
/// reflection, no final xor) over `data`.
///
/// Detects every single-bit error and every burst error of up to 16
/// bits, which is the failure mode a cheap radio link actually shows.
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if crc & 0x8000 != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// The CRC-16 stored in the trailer of `frame`.
///
/// `frame` must be exactly the packed frame bytes (header, records and
/// trailer), not the whole transmit buffer.
pub fn frame_crc(frame: &[u8]) -> Option<u16> {
    if frame.len() < FRAME_HEADER + FRAME_TRAILER {
        return None;
    }
    let at = frame.len() - CRC_LEN;
    Some(u16::from_le_bytes([frame[at], frame[at + 1]]))
}

/// Whether `frame` (exactly the packed frame bytes) carries an intact
/// CRC-16 trailer.
///
/// A frame that fails this check must not be trusted: its records may
/// have been corrupted in transit.
pub fn verify_frame(frame: &[u8]) -> bool {
    match frame_crc(frame) {
        Some(expected) => crc16(&frame[..frame.len() - CRC_LEN]) == expected,
        None => false,
    }
}

/// Why a frame failed to decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The frame is shorter than a header plus a trailer.
    TooShort,
    /// The CRC-16 trailer does not match the frame contents.
    BadCrc,
    /// A record inside the frame is malformed, or the record count in
    /// the header disagrees with the records present.
    BadRecord,
    /// The output buffer was too small for the records in the frame.
    TooManyRecords,
}

/// Decode the records of a packed frame into `out`, verifying the CRC
/// first.
///
/// Returns the number of records written to `out`. A frame whose
/// integrity check fails is rejected as a whole — the safe path is the
/// easy path.
pub fn decode_frame<const N: usize>(
    frame: &[u8],
    out: &mut [Record; N],
) -> Result<usize, FrameError> {
    if frame.len() < FRAME_HEADER + FRAME_TRAILER {
        return Err(FrameError::TooShort);
    }
    if !verify_frame(frame) {
        return Err(FrameError::BadCrc);
    }
    let body = &frame[FRAME_HEADER..frame.len() - FRAME_TRAILER];
    let mut offset = 0usize;
    let mut count = 0usize;
    while offset < body.len() {
        let (rec, used) = match Record::decode_from(&body[offset..]) {
            Some(pair) if pair.1 > 0 => pair,
            _ => return Err(FrameError::BadRecord),
        };
        if count == N {
            return Err(FrameError::TooManyRecords);
        }
        out[count] = rec;
        count += 1;
        offset += used;
    }
    if usize::from(frame[1]) != count {
        return Err(FrameError::BadRecord);
    }
    Ok(count)
}
