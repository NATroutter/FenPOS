//! Chunked writing, plus how io errors map onto a short write or a lost device.

use std::io;

use fenpos_agent::device::settings::SerialSettings;
use fenpos_agent::enums::{Connection, FlowControl, Parity};
use fenpos_agent::serial::chunked::{CHUNK_BYTES, chunk_bytes_for, write_all};

#[test]
fn writes_in_chunks_of_the_bound_and_reports_the_total() {
    let mut lengths = Vec::new();
    let payload = vec![0u8; CHUNK_BYTES * 2 + 100];

    let written = write_all(
        |chunk| {
            lengths.push(chunk.len());
            Ok(chunk.len())
        },
        &payload,
        CHUNK_BYTES,
    );

    assert_eq!(written.unwrap(), payload.len());
    assert_eq!(lengths, vec![4096, 4096, 100]);
}

#[test]
fn stops_at_a_short_write_and_reports_what_arrived() {
    let payload = vec![0u8; CHUNK_BYTES * 3];
    let mut calls = 0;

    let written = write_all(
        |chunk| {
            calls += 1;
            Ok(if calls == 1 { chunk.len() } else { 10 })
        },
        &payload,
        CHUNK_BYTES,
    );

    assert_eq!(written.unwrap(), CHUNK_BYTES + 10);
    assert_eq!(calls, 2, "nothing is written after the short chunk");
}

#[test]
fn passes_a_lost_device_through() {
    let result = write_all(|_| Err(io::Error::other("gone")), &[0u8; 10], CHUNK_BYTES);

    let error = result.expect_err("a write error other than a timeout is a lost device");
    assert_eq!(error.written, 0);
    assert_eq!(error.source.kind(), io::ErrorKind::Other);
}

#[test]
fn a_lost_device_reports_what_arrived_before_it() {
    let payload = vec![0u8; CHUNK_BYTES + 5];
    let mut calls = 0;

    let result = write_all(
        |chunk| {
            calls += 1;
            if calls == 1 {
                Ok(chunk.len())
            } else {
                Err(io::Error::from(io::ErrorKind::BrokenPipe))
            }
        },
        &payload,
        CHUNK_BYTES,
    );

    assert_eq!(result.unwrap_err().written, CHUNK_BYTES);
}

#[test]
fn a_timed_out_chunk_is_a_short_write_rather_than_a_lost_device() {
    let payload = vec![0u8; CHUNK_BYTES * 2];
    let mut calls = 0;

    let written = write_all(
        |chunk| {
            calls += 1;
            if calls == 1 {
                Ok(chunk.len())
            } else {
                Err(io::Error::from(io::ErrorKind::TimedOut))
            }
        },
        &payload,
        CHUNK_BYTES,
    );

    assert_eq!(written.unwrap(), CHUNK_BYTES);
}

#[test]
fn an_interrupted_chunk_is_retried() {
    let payload = vec![0u8; 10];
    let mut calls = 0;

    let written = write_all(
        |chunk| {
            calls += 1;
            if calls == 1 {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(chunk.len())
            }
        },
        &payload,
        CHUNK_BYTES,
    );

    assert_eq!(written.unwrap(), 10);
    assert_eq!(calls, 2);
}

#[test]
fn a_write_that_accepts_nothing_ends_the_attempt() {
    let mut calls = 0;

    let written = write_all(
        |_| {
            calls += 1;
            Ok(0)
        },
        &[0u8; 10],
        CHUNK_BYTES,
    );

    assert_eq!(written.unwrap(), 0);
    assert_eq!(calls, 1, "a zero-length write must not loop forever");
}

#[test]
fn an_empty_payload_writes_nothing() {
    let written = write_all(|_| panic!("nothing to write"), &[], CHUNK_BYTES);

    assert_eq!(written.unwrap(), 0);
}

#[test]
fn writes_in_chunks_of_the_size_it_is_given() {
    let mut lengths = Vec::new();

    let written = write_all(
        |chunk| {
            lengths.push(chunk.len());
            Ok(chunk.len())
        },
        &[0u8; 250],
        100,
    );

    assert_eq!(written.unwrap(), 250);
    assert_eq!(lengths, vec![100, 100, 50]);
}

fn settings(
    baud_rate: u32,
    data_bits: u8,
    parity: Parity,
    stop_bits: u8,
    timeout_ms: u32,
) -> SerialSettings {
    SerialSettings {
        port: "COM3".to_string(),
        connection: Connection::Serial,
        baud_rate,
        data_bits,
        stop_bits,
        parity,
        flow_control: FlowControl::None,
        auto_connect: false,
        auto_reconnect: false,
        reconnect_delay_seconds: 1,
        write_timeout_ms: timeout_ms,
    }
}

#[test]
fn a_chunk_fits_in_half_the_write_timeout_at_the_ports_speed() {
    // 10 bits a byte at 9600 baud is 960 bytes a second, so 2.5 s of it is 2400 bytes.
    assert_eq!(
        chunk_bytes_for(&settings(9600, 8, Parity::None, 1, 5000)),
        2400
    );
    assert_eq!(
        chunk_bytes_for(&settings(2400, 8, Parity::None, 1, 1000)),
        120
    );
    assert_eq!(
        chunk_bytes_for(&settings(1200, 8, Parity::None, 1, 2000)),
        120
    );
}

#[test]
fn the_chunk_size_is_clamped_to_what_is_sensible() {
    // 11 bits a byte (start, 7 data, parity, 2 stop) gives 5 bytes, below the floor.
    assert_eq!(
        chunk_bytes_for(&settings(1200, 7, Parity::Even, 2, 100)),
        64
    );
    assert_eq!(
        chunk_bytes_for(&settings(115200, 8, Parity::None, 1, 5000)),
        4096
    );
}
