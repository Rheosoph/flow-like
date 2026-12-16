use flow_like_types::Value;
use std::sync::Arc;

pub mod aggregate;
pub mod batch_push;
pub mod batch_remove;
pub mod batch_set;
pub mod by_key;
pub mod clear;
pub mod clear_ref;
pub mod construct;
pub mod extend;
pub mod extend_ref;
pub mod filter;
pub mod filter_array_field;
pub mod filter_array_fields;
pub mod find_item;
pub mod get;
pub mod includes;
pub mod join;
pub mod key;
pub mod len;
pub mod make;
pub mod pop;
pub mod pop_ref;
pub mod push;
pub mod push_ref;
pub mod remove_index;
pub mod remove_ref;
pub mod set;
pub mod set_ref;
pub mod shape;
pub mod shuffle;
pub mod sort;

/// The array in `value` as an owned `Vec` with room for `extra` more items. A shared array
/// is copied once into a buffer of the final size instead of being copied and then grown.
pub(crate) fn owned_array_with_room(
    value: Arc<Value>,
    extra: usize,
) -> flow_like_types::Result<Vec<Value>> {
    match Arc::try_unwrap(value) {
        Ok(Value::Array(mut values)) => {
            values.reserve(extra);
            Ok(values)
        }
        Ok(other) => Ok(flow_like_types::json::from_value(other)?),
        Err(shared) => match shared.as_ref() {
            Value::Array(values) => {
                let mut owned = Vec::with_capacity(values.len() + extra);
                owned.extend_from_slice(values);
                Ok(owned)
            }
            other => Ok(flow_like_types::json::from_value(other.clone())?),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::owned_array_with_room;
    use flow_like_types::{Value, json::json};
    use std::sync::Arc;

    #[test]
    fn shared_arrays_are_copied_with_room_and_unique_ones_are_moved() {
        let shared = Arc::new(json!([1, 2, 3]));
        let keep = shared.clone();
        let owned = owned_array_with_room(shared, 1).unwrap();
        assert_eq!(Value::Array(owned.clone()), *keep);
        assert!(owned.capacity() >= 4);

        let unique = Arc::new(json!(["a"]));
        let owned = owned_array_with_room(unique, 2).unwrap();
        assert_eq!(owned, vec![json!("a")]);
        assert!(owned.capacity() >= 3);
    }

    #[test]
    fn non_arrays_keep_the_sequence_type_error() {
        for value in [Arc::new(json!("text")), Arc::new(json!({ "a": 1 }))] {
            let keep = value.clone();
            let shared_error = owned_array_with_room(value, 1).unwrap_err().to_string();
            let unique_error = owned_array_with_room(Arc::new((*keep).clone()), 1)
                .unwrap_err()
                .to_string();
            assert_eq!(shared_error, unique_error);
            assert!(
                shared_error.contains("expected a sequence"),
                "{shared_error}"
            );
        }
    }
}
