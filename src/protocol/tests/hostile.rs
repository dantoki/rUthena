//! Client data is untrusted: nothing a client sends may panic the parser.

use rusthena_protocol::frame::{FrameError, LengthTable};
use rusthena_protocol::pos::{decode_move, decode_pos, encode_move, encode_pos};
use rusthena_protocol::{BytesMut, Pos, client};

/// Small deterministic generator, so a failure can be repeated.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn random_bytes_never_panic() {
    let tables = [LengthTable::login(), LengthTable::character(), LengthTable::map()];
    let ids = [0x64u16, 0x825, 0x65, 0x66, 0xa39, 0x827, 0x436, 0x35f, 0x361, 0xf3, 0x368, 0xb2];
    let mut rng = Rng(0x5eed);
    for _ in 0..300_000 {
        let len = (rng.next() % 90) as usize;
        let mut data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        if len >= 2 && !rng.next().is_multiple_of(4) {
            let id = ids[(rng.next() % ids.len() as u64) as usize];
            data[..2].copy_from_slice(&id.to_le_bytes());
        }
        let _ = client::login(&data);
        let _ = client::character(&data);
        let _ = client::map(&data);
        for table in &tables {
            let mut buf = BytesMut::from(&data[..]);
            while let Ok(Some(packet)) = table.next(&mut buf) {
                assert!(packet.len() >= 2);
            }
        }
    }
}

#[test]
fn every_whole_packet_with_a_handler_parses() {
    let map = LengthTable::map();
    for (id, len) in [(0x436u16, 23), (0x35f, 5), (0x361, 5), (0x368, 6), (0xb2, 3)] {
        let mut buf = BytesMut::zeroed(len);
        buf[..2].copy_from_slice(&id.to_le_bytes());
        let packet = map.next(&mut buf).unwrap().unwrap();
        assert_eq!(packet.len(), len);
        client::map(&packet).unwrap();
    }
}

#[test]
fn bad_lengths_are_rejected() {
    let map = LengthTable::map();
    for len in [0u16, 3, 60_000] {
        let mut buf = BytesMut::from(&[0xf3, 0, len as u8, (len >> 8) as u8][..]);
        assert_eq!(map.next(&mut buf), Err(FrameError::BadLength { id: 0xf3, len: len.into() }));
    }
    let mut unknown = BytesMut::from(&[0xff, 0xff][..]);
    assert_eq!(map.next(&mut unknown), Err(FrameError::Unknown(0xffff)));
}

#[test]
fn packets_split_across_reads_are_joined() {
    let map = LengthTable::map();
    let mut buf = BytesMut::new();
    for byte in [0x5f, 0x03, 1, 2] {
        buf.extend_from_slice(&[byte]);
        assert_eq!(map.next(&mut buf), Ok(None));
    }
    buf.extend_from_slice(&[3, 0x7d]);
    assert_eq!(map.next(&mut buf).unwrap().unwrap().as_ref(), [0x5f, 0x03, 1, 2, 3]);
    assert_eq!(buf.as_ref(), [0x7d]);
}

#[test]
fn positions_round_trip() {
    for x in 0..1024 {
        for y in (0..1024).step_by(7) {
            let p = Pos::new(x, y);
            assert_eq!(decode_pos(encode_pos(p, 5)), (p, 5));
            let q = Pos::new(1023 - y, x);
            assert_eq!(decode_move(encode_move(p, q)), (p, q));
        }
    }
}
