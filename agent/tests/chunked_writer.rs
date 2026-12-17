//! Ports ChunkedWriterTest, plus how io errors map onto a short write or a lost device.

use std::io;

use fenpos_agent::serial::chunked::{CHUNK_BYTES, write_all};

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
    );

    assert_eq!(written.unwrap(), CHUNK_BYTES + 10);
    assert_eq!(calls, 2, "nothing is written after the short chunk");
}

#[test]
fn passes_a_lost_device_through() {
    let result = write_all(|_| Err(io::Error::other("gone")), &[0u8; 10]);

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
    );

    assert_eq!(written.unwrap(), 0);
    assert_eq!(calls, 1, "a zero-length write must not loop forever");
}

#[test]
fn an_empty_payload_writes_nothing() {
    let written = write_all(|_| panic!("nothing to write"), &[]);

    assert_eq!(written.unwrap(), 0);
}
