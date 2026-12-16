//! A small library written as the generator writes models: authors, their books, tags through a
//! table, and rows pointing to books and authors with each `on_delete` rule. For the store and
//! queryset tests.

#![allow(dead_code)]

use django_orm_bridge::types::{Date, Decimal};
use django_orm_bridge::{
    BridgeModel, DefaultOrdering, ExpressionMeta, FieldKind, FieldMeta, Geometry, ModelMeta,
    OnDelete, OrderMeta, RelationKind, RelationMeta, Through,
};
use serde_json::{Map, Value};

type Row = Map<String, Value>;

const fn field(name: &'static str, kind: FieldKind, nullable: bool) -> FieldMeta {
    FieldMeta::new(name, name, kind, nullable)
}

const INT: FieldKind = FieldKind::Int { bits: 64 };
const TEXT: FieldKind = FieldKind::Text;

macro_rules! model {
    ($name:ident, $label:literal, $pk:ident, $pk_type:ty, $fields:expr, $relations:expr, $expressions:expr, $ordering:expr) => {
        impl BridgeModel for $name {
            type Pk = $pk_type;
            type New = Row;
            type Changes = Row;
            const LABEL: &'static str = $label;
            const TABLE: &'static str = $label;
            const PK: &'static str = stringify!($pk);
            const FIELDS: &'static [FieldMeta] = $fields;
            const RELATIONS: &'static [RelationMeta] = $relations;
            const EXPRESSIONS: &'static [ExpressionMeta] = $expressions;
            const ORDERING: DefaultOrdering = $ordering;

            fn pk(&self) -> $pk_type {
                <$pk_type as Clone>::clone(&self.$pk)
            }
        }
    };
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Author {
    pub id: i64,
    pub name: String,
    pub born: Option<Date>,
    pub home: Option<Geometry>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Book {
    pub id: i64,
    pub author_id: i64,
    pub title: String,
    pub pages: Option<i32>,
    pub price: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Tag {
    pub slug: String,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BookTags {
    pub id: i64,
    pub book_id: i64,
    pub tag_id: String,
}

/// SET_NULL to a book.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Review {
    pub id: i64,
    pub book_id: Option<i64>,
}

/// PROTECT a book.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Loan {
    pub id: i64,
    pub book_id: i64,
}

/// RESTRICT an author, CASCADE from a book: deleting the author removes it through the book.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Note {
    pub id: i64,
    pub author_id: i64,
    pub book_id: i64,
}

/// SET_DEFAULT (author 1) to an author.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Badge {
    pub id: i64,
    pub author_id: i64,
}

const fn fk(
    name: &'static str,
    target: &'static str,
    fields: &'static [FieldMeta],
    column: &'static str,
    to: &'static str,
    on_delete: OnDelete,
) -> RelationMeta {
    RelationMeta::new(name, RelationKind::ForeignKey, target, fields)
        .on(column, column, to, to)
        .on_delete(on_delete)
}

const fn reverse(
    name: &'static str,
    from: &'static str,
    fields: &'static [FieldMeta],
    here: &'static str,
    column: &'static str,
) -> RelationMeta {
    RelationMeta::new(name, RelationKind::Reverse, from, fields).on(here, here, column, column)
}

model!(
    Author,
    "library.Author",
    id,
    i64,
    &[
        field("id", INT, false),
        field("name", TEXT, false),
        field("born", FieldKind::Date, true),
        field(
            "home",
            FieldKind::Geometry {
                geography: true,
                srid: 4326
            },
            true
        ),
    ],
    &[
        reverse("books", "library.Book", Book::FIELDS, "id", "author_id"),
        reverse("notes", "library.Note", Note::FIELDS, "id", "author_id"),
    ],
    &[ExpressionMeta::new("book_count", INT, false)],
    DefaultOrdering::Keys(&[OrderMeta::new("name", false)])
);

model!(
    Book,
    "library.Book",
    id,
    i64,
    &[
        field("id", INT, false),
        field("author_id", INT, false),
        field("title", TEXT, false),
        field("pages", FieldKind::Int { bits: 32 }, true),
        field("price", FieldKind::Decimal { scale: 2 }, true),
    ],
    &[
        fk(
            "author",
            "library.Author",
            Author::FIELDS,
            "author_id",
            "id",
            OnDelete::Cascade
        ),
        reverse("reviews", "library.Review", Review::FIELDS, "id", "book_id"),
        RelationMeta::new("tags", RelationKind::ManyToMany, "library.Tag", Tag::FIELDS)
            .on("id", "id", "slug", "slug")
            .through(
                Through::new(
                    "library.BookTags",
                    "library_book_tags",
                    ("book_id", "book_id"),
                    ("tag_id", "tag_id")
                )
                .auto_created()
            ),
    ],
    &[],
    DefaultOrdering::Keys(&[])
);

model!(
    Tag,
    "library.Tag",
    slug,
    String,
    &[field("slug", TEXT, false)],
    &[RelationMeta::new(
        "books",
        RelationKind::ManyToMany,
        "library.Book",
        Book::FIELDS
    )
    .on("slug", "slug", "id", "id")
    .through(
        Through::new(
            "library.BookTags",
            "library_book_tags",
            ("tag_id", "tag_id"),
            ("book_id", "book_id")
        )
        .auto_created()
    )],
    &[],
    DefaultOrdering::Keys(&[])
);

model!(
    BookTags,
    "library.BookTags",
    id,
    i64,
    &[
        field("id", INT, false),
        field("book_id", INT, false),
        field("tag_id", TEXT, false)
    ],
    &[
        fk(
            "book",
            "library.Book",
            Book::FIELDS,
            "book_id",
            "id",
            OnDelete::Cascade
        ),
        fk(
            "tag",
            "library.Tag",
            Tag::FIELDS,
            "tag_id",
            "slug",
            OnDelete::Cascade
        ),
    ],
    &[],
    DefaultOrdering::Keys(&[])
);

model!(
    Review,
    "library.Review",
    id,
    i64,
    &[field("id", INT, false), field("book_id", INT, true)],
    &[fk(
        "book",
        "library.Book",
        Book::FIELDS,
        "book_id",
        "id",
        OnDelete::SetNull
    )],
    &[],
    DefaultOrdering::Keys(&[])
);

model!(
    Loan,
    "library.Loan",
    id,
    i64,
    &[field("id", INT, false), field("book_id", INT, false)],
    &[fk(
        "book",
        "library.Book",
        Book::FIELDS,
        "book_id",
        "id",
        OnDelete::Protect
    )],
    &[],
    DefaultOrdering::Keys(&[])
);

model!(
    Note,
    "library.Note",
    id,
    i64,
    &[
        field("id", INT, false),
        field("author_id", INT, false),
        field("book_id", INT, false)
    ],
    &[
        fk(
            "author",
            "library.Author",
            Author::FIELDS,
            "author_id",
            "id",
            OnDelete::Restrict
        ),
        fk(
            "book",
            "library.Book",
            Book::FIELDS,
            "book_id",
            "id",
            OnDelete::Cascade
        ),
    ],
    &[],
    DefaultOrdering::Keys(&[])
);

model!(
    Badge,
    "library.Badge",
    id,
    i64,
    &[field("id", INT, false), field("author_id", INT, false)],
    &[fk(
        "author",
        "library.Author",
        Author::FIELDS,
        "author_id",
        "id",
        OnDelete::SetDefault(Some("1"))
    )],
    &[],
    DefaultOrdering::Keys(&[])
);

pub static REGISTRY: &[ModelMeta] = &[
    Author::META,
    Book::META,
    Tag::META,
    BookTags::META,
    Review::META,
    Loan::META,
    Note::META,
    Badge::META,
];

pub mod author {
    use django_orm_bridge::types::Date;
    use django_orm_bridge::{Expression, Field, Geometry, Rel};

    use super::{Author, Book, Note};

    pub const ID: Field<Author, i64> = Field::new("id");
    pub const NAME: Field<Author, String> = Field::new("name");
    pub const BORN: Field<Author, Option<Date>> = Field::new("born");
    pub const HOME: Field<Author, Option<Geometry>> = Field::new("home");
    pub const BOOKS: Rel<Author, Book> = Rel::new("books");
    pub const NOTES: Rel<Author, Note> = Rel::new("notes");
    pub const BOOK_COUNT: Expression<Author, i64> = Expression::new("book_count");
}

pub mod book {
    use django_orm_bridge::types::Decimal;
    use django_orm_bridge::{Field, Rel};

    use super::{Author, Book, Review, Tag};

    pub const ID: Field<Book, i64> = Field::new("id");
    pub const AUTHOR_ID: Field<Book, i64> = Field::new("author_id");
    pub const TITLE: Field<Book, String> = Field::new("title");
    pub const PAGES: Field<Book, Option<i32>> = Field::new("pages");
    pub const PRICE: Field<Book, Option<Decimal>> = Field::new("price");
    pub const AUTHOR: Rel<Book, Author> = Rel::new("author");
    pub const REVIEWS: Rel<Book, Review> = Rel::new("reviews");
    pub const TAGS: Rel<Book, Tag> = Rel::new("tags");
}

pub mod tag {
    use django_orm_bridge::{Field, Rel};

    use super::{Book, Tag};

    pub const SLUG: Field<Tag, String> = Field::new("slug");
    pub const BOOKS: Rel<Tag, Book> = Rel::new("books");
}

/// A JSON row.
pub fn row(value: Value) -> Row {
    match value {
        Value::Object(row) => row,
        _ => panic!("a row is an object"),
    }
}

/// A store holding a few authors, books, tags and the rows pointing to them.
pub fn store() -> django_orm_bridge::MemoryStore {
    let s = django_orm_bridge::MemoryStore::new(REGISTRY);
    s.load_json(
        "library.Author",
        [
            serde_json::json!({"id": 1, "name": "Zoë", "born": null, "home": {"srid": 4326, "wkt": "POINT (19.94 50.06)"}}),
            serde_json::json!({"id": 2, "name": "adam", "born": "1980-01-01", "home": {"srid": 4326, "wkt": "POINT (21.01 52.23)"}}),
            serde_json::json!({"id": 3, "name": "Émile", "born": "1990-05-05", "home": null}),
        ],
    )
    .unwrap();
    s.load_json(
        "library.Book",
        [
            serde_json::json!({"id": 1, "author_id": 1, "title": "Tea time", "pages": 100, "price": "9.50"}),
            serde_json::json!({"id": 2, "author_id": 1, "title": "50%_off", "pages": null, "price": null}),
            serde_json::json!({"id": 3, "author_id": 2, "title": "Coffee", "pages": 300, "price": "20.00"}),
            serde_json::json!({"id": 4, "author_id": 2, "title": "tea for two", "pages": 50, "price": "9.5"}),
        ],
    )
    .unwrap();
    s.load_json(
        "library.Tag",
        [
            serde_json::json!({"slug": "drinks"}),
            serde_json::json!({"slug": "fun"}),
            serde_json::json!({"slug": "empty"}),
        ],
    )
    .unwrap();
    s.load_json(
        "library.BookTags",
        [
            serde_json::json!({"id": 1, "book_id": 1, "tag_id": "drinks"}),
            serde_json::json!({"id": 2, "book_id": 1, "tag_id": "fun"}),
            serde_json::json!({"id": 3, "book_id": 3, "tag_id": "drinks"}),
            serde_json::json!({"id": 4, "book_id": 4, "tag_id": "fun"}),
        ],
    )
    .unwrap();
    s.load_json(
        "library.Review",
        [
            serde_json::json!({"id": 1, "book_id": 1}),
            serde_json::json!({"id": 2, "book_id": 3}),
        ],
    )
    .unwrap();
    s.load_json("library.Loan", [serde_json::json!({"id": 1, "book_id": 3})])
        .unwrap();
    s.load_json(
        "library.Note",
        [serde_json::json!({"id": 1, "author_id": 1, "book_id": 1})],
    )
    .unwrap();
    s.load_json(
        "library.Badge",
        [serde_json::json!({"id": 1, "author_id": 2})],
    )
    .unwrap();
    s.mark_all_complete().unwrap();
    s
}
