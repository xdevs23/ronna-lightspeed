use jsonschema::Validator;
use serde_json::{json, Value};

pub struct ActionValidator {
    validator: Validator,
}

impl Default for ActionValidator {
    fn default() -> Self {
        Self::new()
    }
}

impl ActionValidator {
    pub fn new() -> Self {
        let schema = Self::action_schema();
        let validator =
            jsonschema::validator_for(&schema).expect("invalid action schema definition");
        Self { validator }
    }

    pub fn validate(&self, action: &Value) -> Result<(), Vec<String>> {
        if self.validator.is_valid(action) {
            Ok(())
        } else {
            let errors: Vec<String> = self
                .validator
                .iter_errors(action)
                .map(|e| e.to_string())
                .collect();
            Err(errors)
        }
    }

    pub fn is_valid(&self, action: &Value) -> bool {
        self.validator.is_valid(action)
    }

    fn action_schema() -> Value {
        json!({
            "type": "object",
            "required": ["action", "params"],
            "properties": {
                "action": {
                    "type": "string",
                    "enum": [
                        "read_file", "write_file", "list_files", "search_files",
                        "execute_command",
                        "send_message", "broadcast",
                        "query_context", "update_context", "search_context"
                    ]
                },
                "params": { "type": "object" }
            },
            "allOf": [
                { "$ref": "#/$defs/action_params" }
            ],
            "$defs": {
                "action_params": {
                    "if": { "properties": { "action": { "const": "read_file" } } },
                    "then": {
                        "properties": {
                            "params": {
                                "required": ["path"],
                                "properties": {
                                    "path": { "type": "string" },
                                    "offset": { "type": "integer", "minimum": 0 },
                                    "limit": { "type": "integer", "minimum": 1 }
                                }
                            }
                        }
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_read_file_action() {
        let v = ActionValidator::new();
        let action = json!({
            "action": "read_file",
            "params": { "path": "src/main.rs" }
        });
        assert!(v.is_valid(&action));
    }

    #[test]
    fn missing_action_field_rejected() {
        let v = ActionValidator::new();
        let action = json!({ "params": { "path": "test" } });
        assert!(!v.is_valid(&action));
    }

    #[test]
    fn unknown_action_rejected() {
        let v = ActionValidator::new();
        let action = json!({
            "action": "delete_everything",
            "params": {}
        });
        assert!(!v.is_valid(&action));
    }

    #[test]
    fn action_enum_roundtrip() {
        use crate::actions::Action;

        let json_str = r#"{"action":"send_message","params":{"to":"dev-1","content":"hello"}}"#;
        let action: Action = serde_json::from_str(json_str).unwrap();

        if let Action::SendMessage(msg) = &action {
            assert_eq!(msg.to, "dev-1");
            assert_eq!(msg.content, "hello");
        } else {
            panic!("expected SendMessage, got {:?}", action);
        }

        let serialized = serde_json::to_string(&action).unwrap();
        let roundtrip: Action = serde_json::from_str(&serialized).unwrap();
        assert!(matches!(roundtrip, Action::SendMessage(_)));
    }
}
