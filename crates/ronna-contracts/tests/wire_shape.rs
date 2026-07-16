//! Pins the JSON-RPC-shaped frames: the flattened method tag on requests, the
//! adjacently tagged params object, and the response/push envelopes.

use ronna_contracts::{
    BusEvent, RpcError, RpcErrorCode, RpcMethod, RpcRequest, ServerMessage,
};
use serde_json::json;

#[test]
fn request_with_params_round_trips() {
    let frame = json!({
        "id": 7,
        "method": "list_blocks",
        "params": { "conversation_id": 42 }
    });
    let req: RpcRequest = serde_json::from_value(frame.clone()).unwrap();
    assert_eq!(req.id, 7);
    assert!(matches!(req.call, RpcMethod::ListBlocks { conversation_id: 42 }));
    assert_eq!(serde_json::to_value(&req).unwrap(), frame);
}

#[test]
fn request_with_empty_params_round_trips() {
    let frame = json!({
        "id": 1,
        "method": "list_conversations",
        "params": {}
    });
    let req: RpcRequest = serde_json::from_value(frame.clone()).unwrap();
    assert!(matches!(req.call, RpcMethod::ListConversations {}));
    assert_eq!(serde_json::to_value(&req).unwrap(), frame);
}

#[test]
fn response_carries_exactly_one_of_result_or_error() {
    let ok = ServerMessage::Response {
        id: 3,
        seq: 12,
        result: Some(json!([1, 2])),
        error: None,
    };
    assert_eq!(
        serde_json::to_value(&ok).unwrap(),
        json!({ "kind": "response", "id": 3, "seq": 12, "result": [1, 2] })
    );

    let err = ServerMessage::Response {
        id: 4,
        seq: 12,
        result: None,
        error: Some(RpcError {
            code: RpcErrorCode::App,
            message: "conversation not found".into(),
        }),
    };
    assert_eq!(
        serde_json::to_value(&err).unwrap(),
        json!({
            "kind": "response", "id": 4, "seq": 12,
            "error": { "code": "app", "message": "conversation not found" }
        })
    );
}

#[test]
fn push_frame_nests_the_event() {
    let push = ServerMessage::Push {
        seq: 9,
        ts: 123,
        event: BusEvent::BlocksChanged { conversation_id: 1, block_id: 5 },
    };
    assert_eq!(
        serde_json::to_value(&push).unwrap(),
        json!({
            "kind": "push", "seq": 9, "ts": 123,
            "event": { "type": "blocks_changed", "conversation_id": 1, "block_id": 5 }
        })
    );
}
