//! Keys a caller chooses (feature `remote`): where the database assigns a model's key (an
//! `AutoField`, `FieldMeta::generated`), a remote insert or a `save` that would insert may not
//! name it unless the policy allows it (`Policy::client_keys`); a key the database does not
//! assign (a UUID) is the client's. A typed client inserts without a key. A `save` that does not
//! update answers the same whether its key is taken or not.

#![cfg(feature = "remote")]

use std::sync::Arc;

use django_orm_bridge::remote::transport::loopback;
use django_orm_bridge::remote::{Dispatch, Limits, ModelVisitor, Policy, RemoteStore, serve};
use django_orm_bridge::{
    BridgeModel, DefaultOrdering, Field, FieldKind, FieldMeta, MemoryStore, ModelMeta, Q,
    RelationMeta, Store, StoreError,
};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Note {
    id: i64,
    owner_id: i64,
    text: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct NewNote {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<i64>,
    owner_id: i64,
    text: String,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteChanges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

impl BridgeModel for Note {
    type Pk = i64;
    type New = NewNote;
    type Changes = NoteChanges;
    const LABEL: &'static str = "notes.Note";
    const TABLE: &'static str = "notes_note";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = &[
        FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false).generated(),
        FieldMeta::new("owner_id", "owner_id", FieldKind::Int { bits: 64 }, false),
        FieldMeta::new("text", "text", FieldKind::Text, false),
    ];
    const RELATIONS: &'static [RelationMeta] = &[];
    const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);
    fn pk(&self) -> i64 {
        self.id
    }
}

/// A model whose key the client makes (a UUID primary key: not generated).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Tag {
    id: String,
    owner_id: i64,
}

impl BridgeModel for Tag {
    type Pk = String;
    type New = Tag;
    type Changes = serde_json::Map<String, serde_json::Value>;
    const LABEL: &'static str = "notes.Tag";
    const TABLE: &'static str = "notes_tag";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = &[
        FieldMeta::new("id", "id", FieldKind::Uuid, false),
        FieldMeta::new("owner_id", "owner_id", FieldKind::Int { bits: 64 }, false),
    ];
    const RELATIONS: &'static [RelationMeta] = &[];
    const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);
    fn pk(&self) -> String {
        self.id.clone()
    }
}

const NOTE_OWNER: Field<Note, i64> = Field::new("owner_id");
const TAG_OWNER: Field<Tag, i64> = Field::new("owner_id");
static REGISTRY: &[ModelMeta] = &[Note::META, Tag::META];
static MODELS: &[&ModelMeta] = &[&Note::META, &Tag::META];

struct Notes;

impl Dispatch for Notes {
    fn visit<V: ModelVisitor>(&self, label: &str, visitor: V) -> Result<V::Output, V> {
        match label {
            "notes.Note" => Ok(visitor.visit::<Note>()),
            "notes.Tag" => Ok(visitor.visit::<Tag>()),
            _ => Err(visitor),
        }
    }
    fn schema(&self) -> &'static str {
        "notes"
    }
    fn model(&self, label: &str) -> Option<&'static ModelMeta> {
        REGISTRY.iter().find(|m| m.label == label)
    }
    fn models(&self) -> &'static [&'static ModelMeta] {
        MODELS
    }
}

struct User {
    id: i64,
}

fn policy() -> Policy<User> {
    Policy::deny_all()
        .read::<Note, _>(|u: &User| Some(NOTE_OWNER.exact(u.id)))
        .insert::<Note, _>(|u: &User| Some(NOTE_OWNER.exact(u.id)))
        .update::<Note, _>(|u: &User| Some(NOTE_OWNER.exact(u.id)))
        .set_on_insert(NOTE_OWNER, |u: &User| u.id)
        .read::<Tag, _>(|_| Some(Q::all()))
        .insert::<Tag, _>(|u: &User| Some(TAG_OWNER.exact(u.id)))
        .update::<Tag, _>(|u: &User| Some(TAG_OWNER.exact(u.id)))
}

async fn client(policy: Policy<User>) -> (RemoteStore, Arc<MemoryStore>) {
    let store = Arc::new(MemoryStore::new(REGISTRY));
    store
        .load_json(
            "notes.Note",
            [
                serde_json::json!({"id": 1, "owner_id": 7, "text": "mine"}),
                serde_json::json!({"id": 2, "owner_id": 9, "text": "theirs"}),
            ],
        )
        .unwrap();
    store.mark_all_complete().unwrap();
    let (near, far) = loopback();
    let served = store.clone();
    tokio::spawn(async move {
        serve(
            far,
            &*served,
            &Notes,
            &policy,
            User { id: 7 },
            Limits::default(),
        )
        .await
    });
    let (remote, driver) = RemoteStore::connect(near, "notes").await.unwrap();
    tokio::spawn(driver);
    (remote, store)
}

fn assigned(label: &str) -> StoreError {
    StoreError::Refused(format!("{label}: the key is assigned by the service"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_the_database_assigns_is_not_the_clients() {
    let (remote, store) = client(policy()).await;
    // the typed client inserts without a key: the store assigns it
    let new = NewNote {
        id: None,
        owner_id: 0,
        text: "new".into(),
    };
    let made = remote.insert::<Note>(new.clone()).await.unwrap();
    assert_eq!((made.id, made.owner_id), (3, 7));
    // a key ahead of the sequence: refused before the store is asked
    let chosen = remote
        .insert::<Note>(NewNote {
            id: Some(100),
            ..new.clone()
        })
        .await;
    assert_eq!(chosen.map(|n| n.id), Err(assigned("notes.Note")));
    assert_eq!(store.get::<Note>(100).await.unwrap(), None);
    // a save that would insert: refused alike, whether the key is free or another's
    let free = Note {
        id: 100,
        owner_id: 7,
        text: "x".into(),
    };
    let taken = Note {
        id: 2,
        ..free.clone()
    };
    assert_eq!(
        remote.save(free).await.map(|n| n.id),
        Err(assigned("notes.Note"))
    );
    assert_eq!(
        remote.save(taken).await.map(|n| n.id),
        Err(assigned("notes.Note"))
    );
    assert_eq!(store.get::<Note>(2).await.unwrap().unwrap().text, "theirs");
    // a save of the caller's own row updates it
    let mine = Note {
        id: 1,
        owner_id: 7,
        text: "changed".into(),
    };
    assert_eq!(remote.save(mine.clone()).await, Ok(mine));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_policy_may_allow_keys_made_by_the_client() {
    let (remote, store) = client(policy().client_keys::<Note>()).await;
    let made = remote
        .insert::<Note>(NewNote {
            id: Some(100),
            owner_id: 0,
            text: "offline".into(),
        })
        .await
        .unwrap();
    assert_eq!(made.id, 100);
    let saved = remote
        .save(Note {
            id: 101,
            owner_id: 7,
            text: "offline too".into(),
        })
        .await
        .unwrap();
    assert_eq!(saved.id, 101);
    // a key taken by a row the caller may not update stays refused, never overwritten
    let taken = remote
        .save(Note {
            id: 2,
            owner_id: 7,
            text: "x".into(),
        })
        .await;
    assert_eq!(
        taken.map(|n| n.id),
        Err(StoreError::Refused("notes.Note: not allowed".into()))
    );
    assert_eq!(store.get::<Note>(2).await.unwrap().unwrap().text, "theirs");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_the_database_does_not_assign_is_the_clients() {
    let (remote, _) = client(policy()).await;
    let tag = Tag {
        id: "6f1c9e5e-1a54-4b3f-9a52-1f8f3c1b0a11".into(),
        owner_id: 7,
    };
    assert_eq!(remote.insert::<Tag>(tag.clone()).await, Ok(tag.clone()));
    let other = Tag {
        id: "0b0b1c6e-7b0e-4a8e-9f1e-2d4c5b6a7980".into(),
        owner_id: 7,
    };
    assert_eq!(remote.save(other.clone()).await, Ok(other));
}
