//! The outbound queue is bounded by encoded bytes, not by frame count.

use fenpos_agent::link::outbound::{self, MAX_OUTBOUND_BYTES, OutboundError};
use tokio_tungstenite::tungstenite::Message;

fn text_of(message: Message) -> String {
    match message {
        Message::Text(text) => text.as_str().to_string(),
        other => panic!("expected text, got {other:?}"),
    }
}

#[tokio::test]
async fn counts_bytes_not_frames() {
    let (tx, _rx) = outbound::channel(MAX_OUTBOUND_BYTES);
    for i in 0..1000 {
        assert_eq!(Ok(()), tx.try_send("x".repeat(100)), "frame {i}");
    }
}

#[tokio::test]
async fn refuses_a_frame_that_would_pass_the_byte_limit() {
    let (tx, mut rx) = outbound::channel(100);
    assert_eq!(Ok(()), tx.try_send("a".repeat(60)));
    assert_eq!(Err(OutboundError::Full), tx.try_send("b".repeat(50)));
    assert_eq!("a".repeat(60), text_of(rx.recv().await.unwrap()));
    assert_eq!(Ok(()), tx.try_send("b".repeat(50)));
    assert_eq!("b".repeat(50), text_of(rx.recv().await.unwrap()));
}

#[tokio::test]
async fn a_few_large_frames_fill_the_queue_long_before_sixty_four() {
    let (tx, mut rx) = outbound::channel(MAX_OUTBOUND_BYTES);
    let large = "y".repeat(1024 * 1024);
    for _ in 0..4 {
        assert_eq!(Ok(()), tx.try_send(large.clone()));
    }
    assert_eq!(Err(OutboundError::Full), tx.try_send(large.clone()));
    assert_eq!(large, text_of(rx.recv().await.unwrap()));
    assert_eq!(Ok(()), tx.try_send(large));
}

#[tokio::test]
async fn frames_come_out_in_the_order_they_went_in() {
    let (tx, mut rx) = outbound::channel(MAX_OUTBOUND_BYTES);
    for i in 0..5 {
        tx.try_send(format!("frame {i}")).unwrap();
    }
    for i in 0..5 {
        assert_eq!(format!("frame {i}"), text_of(rx.recv().await.unwrap()));
    }
}

#[tokio::test]
async fn try_recv_releases_bytes_too() {
    let (tx, mut rx) = outbound::channel(100);
    tx.try_send("a".repeat(100)).unwrap();
    assert_eq!(Err(OutboundError::Full), tx.try_send("b".to_string()));
    assert!(rx.try_recv().is_some());
    assert_eq!(Ok(()), tx.try_send("b".to_string()));
    assert!(rx.try_recv().is_some());
    assert!(rx.try_recv().is_none());
}

#[tokio::test]
async fn a_dropped_receiver_closes_the_queue() {
    let (tx, rx) = outbound::channel(MAX_OUTBOUND_BYTES);
    drop(rx);
    assert_eq!(Err(OutboundError::Closed), tx.try_send("x".to_string()));
}
