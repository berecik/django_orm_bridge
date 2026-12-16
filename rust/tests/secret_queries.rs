//! A query that filters by a secret field (a token looked up by its hash) shows the value nowhere:
//! not in `Debug` of the condition, the `Q`, the `Query`, the `RawQuery` or the `QuerySet`, at any
//! level (also inside a relation step); it has no JSON form and no canonical form, and a query read
//! from JSON cannot name a secret field. The local store still filters by it.

use django_orm_bridge::{
    BridgeModel, DefaultOrdering, ExpressionMeta, Field, FieldKind, FieldMeta, MemoryStore,
    ModelMeta, Query, QuerySet, RawQuery, Rel, RelationKind, RelationMeta, Store,
};
use serde_json::{Map, Value, json};

const HASH: &str = "S3CR3THASHVALUE";

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Token {
    id: i64,
    owner_id: i64,
    hash: Option<String>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Owner {
    id: i64,
}

const TOKEN_FIELDS: &[FieldMeta] = &[
    FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false),
    FieldMeta::new("owner_id", "owner_id", FieldKind::Int { bits: 64 }, false),
    FieldMeta::new("hash", "hash", FieldKind::Text, false).secret(),
];
const OWNER_FIELDS: &[FieldMeta] = &[FieldMeta::new(
    "id",
    "id",
    FieldKind::Int { bits: 64 },
    false,
)];

impl BridgeModel for Token {
    type Pk = i64;
    type New = Map<String, Value>;
    type Changes = Map<String, Value>;
    const LABEL: &'static str = "keys.Token";
    const TABLE: &'static str = "keys_token";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = TOKEN_FIELDS;
    const RELATIONS: &'static [RelationMeta] = &[];
    const EXPRESSIONS: &'static [ExpressionMeta] = &[];
    const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);

    fn pk(&self) -> i64 {
        self.id
    }
}

impl BridgeModel for Owner {
    type Pk = i64;
    type New = Map<String, Value>;
    type Changes = Map<String, Value>;
    const LABEL: &'static str = "keys.Owner";
    const TABLE: &'static str = "keys_owner";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = OWNER_FIELDS;
    const RELATIONS: &'static [RelationMeta] =
        &[
            RelationMeta::new("tokens", RelationKind::Reverse, "keys.Token", TOKEN_FIELDS)
                .on("id", "id", "owner_id", "owner_id")
                .target_table("keys_token"),
        ];
    const EXPRESSIONS: &'static [ExpressionMeta] = &[];
    const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);

    fn pk(&self) -> i64 {
        self.id
    }
}

const ID: Field<Token, i64> = Field::new("id");
const TOKEN_HASH: Field<Token, Option<String>> = Field::new("hash");
const TOKENS: Rel<Owner, Token> = Rel::new("tokens");

static REGISTRY: &[ModelMeta] = &[<Token as BridgeModel>::META, <Owner as BridgeModel>::META];

fn nowhere(texts: &[String]) {
    for text in texts {
        assert!(!text.contains("S3CR3T"), "the secret in {text}");
    }
}

#[test]
fn debug_prints_secret_at_every_level() {
    let q = TOKEN_HASH.exact(HASH) & ID.gt(0);
    let query = Query::<Token>::all().filter(q.clone()).unwrap();
    let via = TOKENS.via(TOKEN_HASH.exact(HASH));
    let owners = Query::<Owner>::all()
        .filter(via.clone())
        .unwrap()
        .exclude(!via.clone())
        .unwrap();
    let store = MemoryStore::new(REGISTRY);
    let set = QuerySet::from_query(&store, query.clone());
    let texts = [
        format!("{q:?}"),
        format!("{q:#?}"),
        format!("{:?}", q.cond()),
        format!("{query:?}"),
        format!("{query:#?}"),
        format!("{:?}", query.raw()),
        format!("{:?}", query.clone().into_raw().canonical()),
        format!("{via:?} {owners:?} {owners:#?}"),
        format!("{set:?} {set:#?}"),
    ];
    nowhere(&texts);
    assert!(
        texts[0].contains("<secret>") && texts[0].contains("\"hash\""),
        "{}",
        texts[0]
    );
    assert!(texts[7].contains("<secret>"), "{}", texts[7]);
}

#[test]
fn a_query_on_a_secret_has_no_json_form_nor_canonical_form() {
    let query = Query::<Token>::all()
        .filter(TOKEN_HASH.exact(HASH))
        .unwrap();
    for error in [
        serde_json::to_string(&query).unwrap_err().to_string(),
        serde_json::to_string(query.raw()).unwrap_err().to_string(),
        serde_json::to_string(&query.clone().into_raw().canonical())
            .unwrap_err()
            .to_string(),
        query.clone().canonical().unwrap_err().to_string(),
    ] {
        nowhere(std::slice::from_ref(&error));
        assert!(
            error.contains("hash") && error.contains("secret"),
            "{error}"
        );
    }
    let owners = Query::<Owner>::all()
        .filter(TOKENS.via(TOKEN_HASH.exact(HASH)))
        .unwrap();
    assert!(serde_json::to_string(&owners).is_err());
    // what a store runs (its local check) accepts it
    query.check().unwrap();
    owners.check().unwrap();
}

#[test]
fn a_query_read_from_json_cannot_name_a_secret_field() {
    let wire = json!({"filter": {"lookup": {"field": "hash", "op": "exact", "value": HASH}}});
    let raw: RawQuery = serde_json::from_value(wire.clone()).unwrap();
    let error = raw.validate::<Token>().unwrap_err().to_string();
    nowhere(std::slice::from_ref(&error));
    assert!(
        error.contains("keys.Token.hash") && error.contains("secret"),
        "{error}"
    );
    let error = serde_json::from_value::<Query<Token>>(wire)
        .unwrap_err()
        .to_string();
    nowhere(std::slice::from_ref(&error));
    // across a relation too
    let wire = json!({"filter": {"via": {"relation": "tokens", "cond": {"lookup": {"field": "hash", "op": "exact", "value": HASH}}}}});
    assert!(serde_json::from_value::<Query<Owner>>(wire).is_err());
    // and a hand-written "secret" condition is no JSON either
    let wire =
        json!({"filter": {"secret": {"lookup": {"field": "hash", "op": "exact", "value": HASH}}}});
    assert!(serde_json::from_value::<RawQuery>(wire).is_err());
}

#[tokio::test]
async fn the_local_store_still_filters_by_a_secret() {
    let store = MemoryStore::new(REGISTRY);
    store
        .load_json(
            "keys.Token",
            [
                json!({"id": 1, "owner_id": 7, "hash": HASH}),
                json!({"id": 2, "owner_id": 8, "hash": "other"}),
            ],
        )
        .unwrap();
    store
        .load_json("keys.Owner", [json!({"id": 7}), json!({"id": 8})])
        .unwrap();
    store.mark_all_complete().unwrap();
    let found = QuerySet::<Token, _>::new(&store)
        .get(TOKEN_HASH.exact(HASH))
        .await
        .unwrap();
    assert_eq!(found.id, 1);
    let owners = QuerySet::<Owner, _>::new(&store)
        .filter(TOKENS.via(TOKEN_HASH.exact(HASH)))
        .to_vec()
        .await
        .unwrap();
    assert_eq!(owners.iter().map(|o| o.id).collect::<Vec<_>>(), [7]);
    // an error of such a query names the field, never the value
    let error = QuerySet::<Token, _>::new(&store)
        .filter(TOKEN_HASH.exact("S3CR3T\0NUL"))
        .count()
        .await
        .unwrap_err()
        .to_string();
    nowhere(std::slice::from_ref(&error));
    assert!(error.contains("hash"), "{error}");
    let _ = store.count(Query::<Token>::all()).await.unwrap();
}

/// An ordering by a secret field is an oracle (the rows' order tells the hashes' order): a query
/// read from data cannot ask for one. A store's own typed query may.
#[test]
fn a_query_read_from_json_cannot_order_by_a_secret() {
    for wire in [
        json!({"order": [{"field": {"name": "hash", "desc": false}}]}),
        json!({"order": [{"field": {"name": "id", "desc": true}}, {"field": {"name": "hash", "desc": true}}]}),
    ] {
        let raw: RawQuery = serde_json::from_value(wire).unwrap();
        assert_eq!(
            raw.validate::<Token>().unwrap_err(),
            django_orm_bridge::QueryError::Secret {
                model: "keys.Token".into(),
                field: "hash".into()
            }
        );
    }
    let typed = Query::<Token>::all().order_by([TOKEN_HASH.asc()]).unwrap();
    assert_eq!(typed.check(), Ok(()));
}
