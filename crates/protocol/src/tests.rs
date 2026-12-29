mod speed;

use super::*;
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn strict_json_rejects_duplicates_and_excess_depth() {
    assert!(strict_json(br#"{"a":1,"a":2}"#).is_err());
    assert!(strict_json(br#"{"a":{"a":1,"a":2}}"#).is_err());
    assert!(strict_json(format!("{}0{}", "[".repeat(34), "]".repeat(34)).as_bytes()).is_err());
    assert!(strict_json(br#"{"a":[1,true,null,"text"]}"#).is_ok());
}

#[test]
fn frame_decode_enforces_single_pass_strict_object() {
    let dup = Frame {
        kind: Kind::HelloAck,
        request_id: 1,
        payload: br#"{"max_connections":1,"max_connections":2}"#.to_vec(),
    };
    assert!(dup.decode::<HelloAck>().is_err());

    let array = Frame {
        kind: Kind::HelloAck,
        request_id: 1,
        payload: br#"["not-an-object"]"#.to_vec(),
    };
    assert!(array.decode::<HelloAck>().is_err());
}

#[test]
fn kill_target_serializes_cleanly() {
    let all = KillRequest {
        target: KillTarget::All,
    };
    assert_eq!(serde_json::to_string(&all).unwrap(), r#"{"scope":"all"}"#);
    let by_port = KillRequest {
        target: KillTarget::RelayPort { relay_port: 9000 },
    };
    assert_eq!(
        serde_json::to_string(&by_port).unwrap(),
        r#"{"scope":"relay_port","relay_port":9000}"#
    );
    let by_session = KillRequest {
        target: KillTarget::Session {
            session_id: "abc".into(),
        },
    };
    assert_eq!(
        serde_json::to_string(&by_session).unwrap(),
        r#"{"scope":"session","session_id":"abc"}"#
    );
}

#[test]
fn kill_target_rejects_conflicting_or_unknown_fields() {
    for payload in [
        r#"{"scope":"all","session_id":"abc"}"#,
        r#"{"scope":"all","relay_port":9000}"#,
        r#"{"scope":"session","session_id":"abc","relay_port":9000}"#,
        r#"{"scope":"relay_port","relay_port":9000,"session_id":"abc"}"#,
        r#"{"scope":"all","unknown":true}"#,
    ] {
        let frame = Frame {
            kind: Kind::Kill,
            request_id: 1,
            payload: payload.as_bytes().to_vec(),
        };
        assert!(frame.decode::<KillRequest>().is_err(), "accepted {payload}");
    }
}

#[tokio::test]
async fn golden_empty_frame_and_fragmentation() {
    let (a, b) = tokio::io::duplex(1);
    let sending = tokio::spawn(async move {
        Framed::new(a).send(Kind::Ping, 7, &Empty {}).await.unwrap();
    });
    let mut framed = Framed::new(b);
    let frame = framed.recv().await.unwrap();
    sending.await.unwrap();
    assert_eq!(frame.kind, Kind::Ping);
    assert_eq!(frame.request_id, 7);
    assert_eq!(frame.payload, b"{}");
}

#[tokio::test]
async fn send_matches_ping_golden_and_receive_resumes_fragment() {
    let expected = [0x00, 0x1e, 0, 0, 0, 7, 0, 0, 0, 2, 0x7b, 0x7d];
    let (a, mut b) = tokio::io::duplex(64);
    Framed::new(a).send(Kind::Ping, 7, &Empty {}).await.unwrap();
    let mut actual = [0; 12];
    b.read_exact(&mut actual).await.unwrap();
    assert_eq!(actual, expected);

    let (a, mut b) = tokio::io::duplex(64);
    let mut receiver = Framed::new(a);
    b.write_all(&actual[..11]).await.unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(5), receiver.recv())
            .await
            .is_err()
    );
    b.write_all(&actual[11..]).await.unwrap();
    assert_eq!(receiver.recv().await.unwrap().request_id, 7);
}

#[tokio::test]
async fn sends_hello_and_error_golden_frames() {
    const HELLO_FRAME: &[u8] = b"\x00\x01\x00\x00\x00\x01\x00\x00\x00\x02{}";
    const ERROR_FRAME: &[u8] = b"\x00\x1b\x00\x00\x00\x02\x00\x00\x00\x5d\
        {\"code\":\"PORT_CONFLICT\",\
        \"message\":\"relay port or session is already in use\",\
        \"retryable\":true}";

    async fn assert_frame<T: Serialize>(kind: Kind, request_id: u32, payload: T, expected: &[u8]) {
        let (writer, mut reader) = tokio::io::duplex(expected.len());
        Framed::new(writer)
            .send(kind, request_id, &payload)
            .await
            .unwrap();
        let mut actual = Vec::new();
        reader.read_to_end(&mut actual).await.unwrap();
        assert_eq!(actual, expected);
    }

    assert_frame(Kind::Hello, 1, Empty {}, HELLO_FRAME).await;
    assert_frame(
        Kind::Error,
        2,
        ErrorPayload {
            code: "PORT_CONFLICT".into(),
            message: "relay port or session is already in use".into(),
            retryable: true,
        },
        ERROR_FRAME,
    )
    .await;
}
