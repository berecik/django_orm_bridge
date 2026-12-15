//! Secret fields: a password hash, a token's hash. Django marks them (`ORM_BRIDGE['SECRET_FIELDS']`,
//! a model's `ORM_BRIDGE_SECRET_FIELDS`, the `password` of every user model by default), and the
//! generated model keeps them out of everything that leaves the process:
//!
//! - **JSON**: never serialised (`serde_json::to_string(&model)` has no such key); a JSON form
//!   without the field reads as its empty value (`""`, no bytes, `None`).
//! - **`Debug`**: prints `<secret>` instead of the value, on `Model`, `New` and `Changes`.
//! - **Metadata**: [`FieldMeta::secret`](crate::FieldMeta) is true and the field's handle says
//!   so ([`Field::is_secret`](crate::Field::is_secret)), so a store that sends rows elsewhere can
//!   refuse the field.
//!
//! A store that holds rows in this process still has them: [`crate::MemoryStore`] and
//! [`crate::SeaOrmStore`] read, write and filter by a secret field (a token is looked up by its
//! hash). Since a row read from JSON holds the empty value in place of the secret, **`save()` of a
//! row that exists leaves its secret fields as they are** in both stores: a secret is written by
//! an explicit write only (`create`/`insert`, `update` with `Changes`, `queryset.update`), or by
//! `save()` of a new row.

use std::cell::Cell;
use std::fmt;

use serde_json::Value;

use crate::model::{FieldKind, FieldMeta};

thread_local! {
    static REVEALED: Cell<u32> = const { Cell::new(0) };
}

struct Revealed;

impl Drop for Revealed {
    fn drop(&mut self) {
        REVEALED.with(|r| r.set(r.get() - 1));
    }
}

/// Runs `f` with the secret fields serialised: for a store that keeps rows as JSON in this process
/// (as [`crate::MemoryStore`] does), never for JSON that leaves it. Only the serialisation done
/// by `f` on this thread, synchronously, sees the secrets.
pub fn with_secrets<R>(f: impl FnOnce() -> R) -> R {
    REVEALED.with(|r| r.set(r.get() + 1));
    let _revealed = Revealed;
    f()
}

fn revealed() -> bool {
    REVEALED.with(|r| r.get() > 0)
}

/// `#[serde(skip_serializing_if = ...)]` of a secret field: skipped unless inside [`with_secrets`].
pub fn secret_hidden<T: ?Sized>(_: &T) -> bool {
    !revealed()
}

/// The same for an optional secret (of `New` or `Changes`): skipped when absent too.
pub fn secret_absent<T>(value: &Option<T>) -> bool {
    value.is_none() || !revealed()
}

/// What `Debug` prints in place of a secret value.
pub struct SecretDebug;

impl fmt::Debug for SecretDebug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<secret>")
    }
}

/// The value a secret field left out of a JSON row stands for: `""` for text, no bytes, `null` for
/// a nullable field; None for a field of another kind (the generator refuses such a secret).
pub(crate) fn empty_value(field: &FieldMeta) -> Option<Value> {
    if field.nullable {
        return Some(Value::Null);
    }
    match field.kind {
        FieldKind::Text | FieldKind::File => Some(Value::String(String::new())),
        FieldKind::Bytes => Some(Value::Array(Vec::new())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Serialize)]
    struct Row {
        name: &'static str,
        #[serde(skip_serializing_if = "secret_hidden")]
        hash: &'static str,
    }

    #[test]
    fn a_secret_is_serialised_only_inside_with_secrets() {
        let row = Row {
            name: "ada",
            hash: "s3cr3t",
        };
        assert_eq!(serde_json::to_string(&row).unwrap(), r#"{"name":"ada"}"#);
        let inside = with_secrets(|| serde_json::to_string(&row).unwrap());
        assert_eq!(inside, r#"{"name":"ada","hash":"s3cr3t"}"#);
        // nested, and after a panic inside, the count comes back
        let nested = with_secrets(|| with_secrets(|| serde_json::to_string(&row).unwrap()));
        assert_eq!(nested, inside);
        let _ = std::panic::catch_unwind(|| with_secrets(|| panic!("inside")));
        assert_eq!(serde_json::to_string(&row).unwrap(), r#"{"name":"ada"}"#);
    }

    #[test]
    fn debug_prints_secret() {
        assert_eq!(format!("{:?}", SecretDebug), "<secret>");
        assert_eq!(
            format!("{:#?}", Some(SecretDebug)),
            "Some(\n    <secret>,\n)"
        );
    }

    #[test]
    fn an_absent_optional_secret_is_skipped() {
        assert!(secret_absent::<u8>(&None));
        assert!(secret_absent(&Some(1)));
        assert!(!with_secrets(|| secret_absent(&Some(1))));
    }
}
