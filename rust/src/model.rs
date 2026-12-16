//! What a generated model says about itself, with no database: its label, table, key, fields and
//! relations ([`BridgeModel`]), and typed handles naming one of its fields ([`Field`]) or
//! relations ([`Rel`]), from which queries are built. Plain: no SQL is assumed, so all of it runs
//! in WebAssembly and over rows held in memory.

use std::fmt;
use std::marker::PhantomData;

/// A Django model as the generator writes it: one `Model` struct per model, in its JSON form
/// (serde), with its metadata as constants.
pub trait BridgeModel:
    Clone + Send + Sync + serde::Serialize + serde::de::DeserializeOwned + 'static
{
    /// The Rust type of the primary key.
    type Pk: Clone + Send + Sync + serde::Serialize + serde::de::DeserializeOwned;
    /// The values of a row to insert (`Model::objects(&store).create(new)`): the fields without a
    /// default plain, the others `Option` (None: not given). In the JSON form of the model, the
    /// fields not given left out.
    type New: Clone + Send + Sync + serde::Serialize + serde::de::DeserializeOwned + 'static;
    /// The fields to change (`queryset.update(changes)`): each `Option` (None: unchanged), a
    /// nullable one `Option<Option<T>>` (`Some(None)`: set it NULL). In the JSON form of the
    /// model, the fields left unchanged left out.
    type Changes: Clone + Send + Sync + serde::Serialize + serde::de::DeserializeOwned + 'static;
    /// The Django label, `"places.Place"`.
    const LABEL: &'static str;
    /// The table, `"places_place"`.
    const TABLE: &'static str;
    /// The name of the primary key's field (its `attname`, as in [`Self::FIELDS`]).
    const PK: &'static str;
    /// The model's own columns, in the order of the struct (Django's field order).
    const FIELDS: &'static [FieldMeta];
    /// Every way the model reaches another one: forward, reverse and many-to-many relations.
    const RELATIONS: &'static [RelationMeta];
    /// The `@expression` members, which a query may filter and order by.
    const EXPRESSIONS: &'static [ExpressionMeta] = &[];
    /// Django's `Meta.ordering`: the order of a query that sets none.
    const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);
    /// With the `seaorm` feature: how [`crate::SeaOrmStore`] reaches the model's SeaORM entity.
    /// A generated model built with its crate's `seaorm` feature sets it
    /// (`Some(SeaOrmOps::of::<Self>())`, from its `impl SeaOrmModel`); None (the default) makes
    /// the SQL store refuse the model.
    #[cfg(feature = "seaorm")]
    const SEA_ORM: Option<crate::store_seaorm::SeaOrmOps<Self>> = None;
    /// All of the above in one value, for code that handles models by label (a store's
    /// registry).
    const META: ModelMeta = ModelMeta {
        label: Self::LABEL,
        table: Self::TABLE,
        pk: Self::PK,
        fields: Self::FIELDS,
        relations: Self::RELATIONS,
        expressions: Self::EXPRESSIONS,
        ordering: Self::ORDERING,
    };

    /// The value of the primary key of this row.
    fn pk(&self) -> Self::Pk;

    /// The field named `name` (an `attname`: `shop_id`, not `shop`).
    fn field_meta(name: &str) -> Option<&'static FieldMeta> {
        Self::FIELDS.iter().find(|f| f.name == name)
    }

    /// The relation named `name`.
    fn relation_meta(name: &str) -> Option<&'static RelationMeta> {
        Self::RELATIONS.iter().find(|r| r.name == name)
    }

    /// The `@expression` member named `name`.
    fn expression_meta(name: &str) -> Option<&'static ExpressionMeta> {
        Self::EXPRESSIONS.iter().find(|e| e.name == name)
    }
}

/// An `@expression` member: a value the database computes for a row (its SQL is in the
/// generated `<NAME>_SQL` constant), of the kind its Python annotation gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ExpressionMeta {
    /// The member's name, as on the Django model.
    pub name: &'static str,
    /// `Int`, `Float`, `Bool` or `Text`, from the annotation (`int`, `float`, `bool`, `str`).
    pub kind: FieldKind,
    /// Whether the annotation allows `None`.
    pub nullable: bool,
    /// Whether the member reads a secret field: the export refuses such a member, so a generated
    /// crate has none; a description that carries one anyway is marked so, and no query read from
    /// data, nor the data API, uses it (it would be an oracle on the secret).
    pub secret: bool,
}

/// The metadata of a model as one value ([`BridgeModel::META`]); a generated crate lists them all
/// in its `registry()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ModelMeta {
    /// The Django label, `"library.Book"`.
    pub label: &'static str,
    /// The database table.
    pub table: &'static str,
    /// The primary key's field name.
    pub pk: &'static str,
    /// The model's own columns, in the struct's order.
    pub fields: &'static [FieldMeta],
    /// Every forward, reverse and many-to-many relation.
    pub relations: &'static [RelationMeta],
    /// The `@expression` members.
    pub expressions: &'static [ExpressionMeta],
    /// `Meta.ordering`, as far as it is carried.
    pub ordering: DefaultOrdering,
}

impl ModelMeta {
    /// The field named `name` (its `attname`).
    pub fn field(&self, name: &str) -> Option<&'static FieldMeta> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// The relation named `name`.
    pub fn relation(&self, name: &str) -> Option<&'static RelationMeta> {
        self.relations.iter().find(|r| r.name == name)
    }
}

/// What deleting a row does to the rows whose foreign key points to it (Django's `on_delete`; a
/// database-level form, `DB_CASCADE` and the like, is the same rule applied by the database).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OnDelete {
    /// Delete the rows that point to it too.
    Cascade,
    /// Refuse while such a row exists, even one the same delete would remove.
    Protect,
    /// Refuse unless the row is removed by the same delete through another relation.
    Restrict,
    /// Set the pointing field to NULL.
    SetNull,
    /// Set the field's default, given as JSON text; None when the default is not a constant.
    SetDefault(Option<&'static str>),
    /// Leave the pointing rows alone (the database decides).
    DoNothing,
}

/// A model's `Meta.ordering`, as far as the generator could carry it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DefaultOrdering {
    /// Plain fields of the model, each ascending or descending (none: the rows have no order).
    Keys(&'static [OrderMeta]),
    /// `Meta.ordering` names what a query cannot express (a relation path, an expression,
    /// `"?"`): a store refuses a query that would rely on it, rather than order otherwise.
    NotCarried(&'static str),
}

/// One key of `Meta.ordering`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct OrderMeta {
    /// The field's `attname`.
    pub field: &'static str,
    /// Descending (`"-field"` in Django).
    pub desc: bool,
}

impl OrderMeta {
    /// A key of `Meta.ordering`.
    pub const fn new(field: &'static str, desc: bool) -> OrderMeta {
        OrderMeta { field, desc }
    }
}

/// What a column holds, as the JSON form of a model writes it (the table in docs/json-form.md).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FieldKind {
    /// Every integer field and an automatic key: a JSON number, held in `bits` bits (16, 32 or
    /// 64, as the Rust type of the field).
    /// Every integer field and an automatic key, a JSON number held in `bits` bits.
    Int {
        /// 16, 32 or 64, as the Rust type of the field.
        bits: u8,
    },
    /// `FloatField`: a JSON number.
    Float,
    /// `BooleanField`.
    Bool,
    /// `CharField`, `TextField` and their subclasses (`SlugField`, `EmailField`, `URLField`...).
    Text,
    /// `DecimalField`: a string with `scale` digits after the point.
    /// `DecimalField`, a string with `scale` digits after the point.
    Decimal {
        /// The column's `decimal_places`.
        scale: u32,
    },
    /// `DateTimeField`: ISO 8601 with an offset.
    DateTime,
    /// `DateField`.
    Date,
    /// `TimeField`.
    Time,
    /// `UUIDField`: a string.
    Uuid,
    /// `JSONField`: the value itself.
    Json,
    /// `BinaryField`: an array of bytes.
    Bytes,
    /// A geometry, `{"srid", "wkt"}`: on a `geography` column (distances on the earth) or a
    /// `geometry` one (distances in the SRID's units).
    /// A geometry, `{"srid", "wkt"}`, on a `geography` or a `geometry` column in the SRID `srid`.
    Geometry {
        /// A `geography` column (distances on the earth) rather than a `geometry` one.
        geography: bool,
        /// The column's SRID.
        srid: i32,
    },
    /// `GenericIPAddressField`: the address as text.
    Ip,
    /// `FileField`, `ImageField`: the stored name.
    File,
    /// A field class mapped by the project (`ORM_BRIDGE['TYPES']`) that is none of the above.
    Other,
}

/// The stable name of a kind, as messages and `orm_bridge explain` write it: `int16`, `int32`,
/// `int64`, `float`, `bool`, `text`, `decimal(<scale>)`, `datetime`, `date`, `time`, `uuid`,
/// `json`, `bytes`, `geometry(<srid>)`, `geography(<srid>)`, `ip`, `file`, `other`.
impl fmt::Display for FieldKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FieldKind::Int { bits } => write!(f, "int{bits}"),
            FieldKind::Float => f.write_str("float"),
            FieldKind::Bool => f.write_str("bool"),
            FieldKind::Text => f.write_str("text"),
            FieldKind::Decimal { scale } => write!(f, "decimal({scale})"),
            FieldKind::DateTime => f.write_str("datetime"),
            FieldKind::Date => f.write_str("date"),
            FieldKind::Time => f.write_str("time"),
            FieldKind::Uuid => f.write_str("uuid"),
            FieldKind::Json => f.write_str("json"),
            FieldKind::Bytes => f.write_str("bytes"),
            FieldKind::Geometry {
                geography: true,
                srid,
            } => write!(f, "geography({srid})"),
            FieldKind::Geometry { srid, .. } => write!(f, "geometry({srid})"),
            FieldKind::Ip => f.write_str("ip"),
            FieldKind::File => f.write_str("file"),
            FieldKind::Other => f.write_str("other"),
        }
    }
}

/// One column of a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct FieldMeta {
    /// The field's `attname`: the key of the JSON form and the name of the struct field.
    pub name: &'static str,
    /// The database column.
    pub column: &'static str,
    /// What it holds; a foreign key's column holds what the field it points to holds.
    pub kind: FieldKind,
    /// Whether it may be `null`.
    pub nullable: bool,
    /// A secret field (a password hash): never serialised, never printed; a store that sends rows
    /// elsewhere leaves it out ([`crate::secret`]).
    pub secret: bool,
    /// Django's `max_length` of the field (a `CharField`, `SlugField`, `EmailField`, `FileField`),
    /// in characters, as Django validates it; `None` when Django gives none. Carried for a front's
    /// forms; no store checks it (the database's column does).
    pub max_length: Option<u32>,
    /// A key the database assigns (Django's `AutoField`, `BigAutoField`, `SmallAutoField`): a
    /// remote client may not choose it unless the policy allows it (`Policy::client_keys`).
    pub generated: bool,
    /// Django's `auto_now`: the store sets it on every save (a SQL store; the in-memory store has
    /// no clock and keeps the stored value). When a policy of the data API makes it read-only, a
    /// `save` onto a stored row ignores what the row says of it. Set by code generated since
    /// 0.5.1; false in a crate generated by 0.5.0.
    pub auto_now: bool,
    /// Django's `auto_now_add`: the store sets it on an insert. Read-only under a policy, it is
    /// ignored in a `save` onto a stored row, as [`Self::auto_now`]. Set by code generated since
    /// 0.5.1.
    pub auto_now_add: bool,
}

/// How a relation reaches the other model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RelationKind {
    /// A `ForeignKey` of this model: one row of the target, or none when the column is null.
    ForeignKey,
    /// A `OneToOneField` of this model.
    OneToOne,
    /// A `ForeignKey` of the target pointing here: any number of the target's rows.
    Reverse,
    /// A `OneToOneField` of the target pointing here: one row of the target or none.
    ReverseOneToOne,
    /// A `ManyToManyField`, from either side, through [`RelationMeta::through`].
    ManyToMany,
}

/// One way a model reaches another. A row of the target is related when its `target_field`
/// equals this row's `field` (for a many-to-many: through a row of the `through` table).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct RelationMeta {
    /// The name Django gives it on this model: `shop`, `products`, `categories`.
    pub name: &'static str,
    /// How the relation reaches the other model.
    pub kind: RelationKind,
    /// The label of the model it reaches.
    pub target: &'static str,
    /// This model's field (and its column) that the relation matches: the foreign key's own
    /// column for a forward relation, the field pointed to for a reverse or many-to-many one.
    pub field: &'static str,
    /// The column of `field`.
    pub column: &'static str,
    /// The target's field (and its column) matched against `field`.
    pub target_field: &'static str,
    /// The column of `target_field`.
    pub target_column: &'static str,
    /// The fields of the target model (its `BridgeModel::FIELDS`), so a condition across the
    /// relation can be checked without the target's type.
    pub target_fields: &'static [FieldMeta],
    /// The target model's table (its `BridgeModel::TABLE`), for a store that follows the relation
    /// in SQL; empty when not given ([`Self::target_table`]).
    pub target_table: &'static str,
    /// The through table of a many-to-many relation.
    pub through: Option<Through>,
    /// A forward relation's `on_delete` (the other kinds: `DoNothing`).
    pub on_delete: OnDelete,
    /// The target model's relations (its `BridgeModel::RELATIONS`), so a store can follow a
    /// relation step inside a step: a server's narrowing that crosses a relation, composed inside
    /// a step of a request. `None` when not given ([`Self::target_relations`]): a step inside a
    /// step across this relation is then refused.
    pub target_relations: Option<TargetRelations>,
}

/// The relations of a relation's target, read when needed: a function, because two models that
/// reach each other cannot hold each other's relations as constants.
#[derive(Clone, Copy)]
pub struct TargetRelations(fn() -> &'static [RelationMeta]);

impl TargetRelations {
    /// The target's relations.
    pub fn get(self) -> &'static [RelationMeta] {
        (self.0)()
    }
}

impl std::fmt::Debug for TargetRelations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TargetRelations(..)")
    }
}

// equal when they give the same relations: a function's address is no identity
impl PartialEq for TargetRelations {
    fn eq(&self, other: &TargetRelations) -> bool {
        std::ptr::eq(self.get(), other.get())
    }
}

impl Eq for TargetRelations {}

impl std::hash::Hash for TargetRelations {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::ptr::hash(self.get(), state);
    }
}

/// The table between the two sides of a many-to-many relation: its row links the row whose
/// `field` equals its `source_field` to the target row whose `target_field` equals its own
/// `target_field`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Through {
    /// The label of the through model (`shop.Shop_categories`, or an explicit `through=` model).
    pub label: &'static str,
    /// The through model's table.
    pub table: &'static str,
    /// The through model's column pointing to this side.
    pub source_field: &'static str,
    /// The through table's column pointing to this side.
    pub source_column: &'static str,
    /// The through model's column pointing to the target.
    pub target_field: &'static str,
    /// The through table's column pointing to the target.
    pub target_column: &'static str,
    /// Whether Django created the through model (`through._meta.auto_created`): a bare link table,
    /// whose rows follow the rows they link. An explicit `through=` model is a model of its own.
    pub auto_created: bool,
}

// The metadata structs are `#[non_exhaustive]`, so a later version may add to them: generated
// code and hand-written models build them with these constructors.

impl FieldMeta {
    /// A column: its field name, its column, its kind and whether it may be NULL; not secret.
    pub const fn new(
        name: &'static str,
        column: &'static str,
        kind: FieldKind,
        nullable: bool,
    ) -> FieldMeta {
        FieldMeta {
            name,
            column,
            kind,
            nullable,
            secret: false,
            max_length: None,
            generated: false,
            auto_now: false,
            auto_now_add: false,
        }
    }

    /// The same column, set by the store on every save ([`Self::auto_now`]).
    pub const fn auto_now(mut self) -> FieldMeta {
        self.auto_now = true;
        self
    }

    /// The same column, set by the store on an insert ([`Self::auto_now_add`]).
    pub const fn auto_now_add(mut self) -> FieldMeta {
        self.auto_now_add = true;
        self
    }

    /// The same column, a key the database assigns ([`Self::generated`]).
    pub const fn generated(mut self) -> FieldMeta {
        self.generated = true;
        self
    }

    /// The same column, secret ([`crate::secret`]).
    pub const fn secret(mut self) -> FieldMeta {
        self.secret = true;
        self
    }

    /// The same column, with Django's `max_length`.
    pub const fn max_length(mut self, characters: u32) -> FieldMeta {
        self.max_length = Some(characters);
        self
    }
}

impl ExpressionMeta {
    /// An `@expression` member: its name, the kind of its value and whether it can be NULL.
    pub const fn new(name: &'static str, kind: FieldKind, nullable: bool) -> ExpressionMeta {
        ExpressionMeta {
            name,
            kind,
            nullable,
            secret: false,
        }
    }

    /// The same member, reading a secret field: refused in a query read from data and by the
    /// data API.
    pub const fn secret(mut self) -> ExpressionMeta {
        self.secret = true;
        self
    }
}

impl RelationMeta {
    /// The relation `name` of the given kind, reaching the model `target` whose fields are
    /// `target_fields`; [`Self::on`] says which fields it matches, [`Self::through`] the table of
    /// a many-to-many.
    pub const fn new(
        name: &'static str,
        kind: RelationKind,
        target: &'static str,
        target_fields: &'static [FieldMeta],
    ) -> RelationMeta {
        RelationMeta {
            name,
            kind,
            target,
            field: "",
            column: "",
            target_field: "",
            target_column: "",
            target_fields,
            target_table: "",
            through: None,
            on_delete: OnDelete::DoNothing,
            target_relations: None,
        }
    }

    /// This model's field and column, matched against the target's field and column.
    pub const fn on(
        mut self,
        field: &'static str,
        column: &'static str,
        target_field: &'static str,
        target_column: &'static str,
    ) -> RelationMeta {
        self.field = field;
        self.column = column;
        self.target_field = target_field;
        self.target_column = target_column;
        self
    }

    /// The target model's table.
    pub const fn target_table(mut self, table: &'static str) -> RelationMeta {
        self.target_table = table;
        self
    }

    /// The target model's relations, `|| Target::RELATIONS`: a store can then follow a relation
    /// step inside a step across this relation (a server's narrowing composed into a request).
    pub const fn target_relations(
        mut self,
        relations: fn() -> &'static [RelationMeta],
    ) -> RelationMeta {
        self.target_relations = Some(TargetRelations(relations));
        self
    }

    /// The same relation through a many-to-many table.
    pub const fn through(mut self, through: Through) -> RelationMeta {
        self.through = Some(through);
        self
    }

    /// The same relation with its `on_delete` rule.
    pub const fn on_delete(mut self, on_delete: OnDelete) -> RelationMeta {
        self.on_delete = on_delete;
        self
    }
}

impl Through {
    /// The through model `label` and its `table`, whose columns point to this side and the target.
    pub const fn new(
        label: &'static str,
        table: &'static str,
        source: (&'static str, &'static str),
        target: (&'static str, &'static str),
    ) -> Through {
        Through {
            label,
            table,
            source_field: source.0,
            source_column: source.1,
            target_field: target.0,
            target_column: target.1,
            auto_created: false,
        }
    }

    /// The same through model, created by Django (a bare link table).
    pub const fn auto_created(mut self) -> Through {
        self.auto_created = true;
        self
    }
}

/// A typed handle on a field of the model `M` whose Rust value type is `T` (the struct field's
/// type, `Option<_>` for a nullable one): `place::fields::TITLE`. Free to copy; it holds the
/// field's name only.
pub struct Field<M, T> {
    /// The field's `attname`.
    pub name: &'static str,
    marker: PhantomData<fn() -> (M, T)>,
}

impl<M, T> Field<M, T> {
    /// The handle of the field `name`.
    pub const fn new(name: &'static str) -> Self {
        Field {
            name,
            marker: PhantomData,
        }
    }
}

impl<M: BridgeModel, T> Field<M, T> {
    /// The field's metadata. Panics when `M` does not describe a field of that name, which a
    /// generated handle always does.
    pub fn meta(&self) -> &'static FieldMeta {
        M::field_meta(self.name)
            .unwrap_or_else(|| panic!("{} has no field {}", M::LABEL, self.name))
    }

    /// Whether the field is secret ([`crate::secret`]): a store that sends rows or conditions
    /// elsewhere refuses it.
    pub fn is_secret(&self) -> bool {
        self.meta().secret
    }
}

/// A typed handle on a relation of the model `M` reaching the model `Target`:
/// `place::fields::DESCRIPTIONS`.
pub struct Rel<M, Target> {
    /// The relation's name on the model.
    pub name: &'static str,
    marker: PhantomData<fn() -> (M, Target)>,
}

impl<M, Target> Rel<M, Target> {
    /// The handle of the relation `name`.
    pub const fn new(name: &'static str) -> Self {
        Rel {
            name,
            marker: PhantomData,
        }
    }
}

impl<M: BridgeModel, Target> Rel<M, Target> {
    /// The relation's metadata. Panics when `M` does not describe a relation of that name,
    /// which a generated handle always does.
    pub fn meta(&self) -> &'static RelationMeta {
        M::relation_meta(self.name)
            .unwrap_or_else(|| panic!("{} has no relation {}", M::LABEL, self.name))
    }
}

/// A typed handle on an `@expression` member of the model `M` whose value is a `T` (`i64`,
/// `f64`, `bool`, `String`, `Option` of one when the annotation allows None):
/// `shop::expressions::PRODUCT_COUNT`. The database computes it; a query filters and orders by it.
pub struct Expression<M, T> {
    /// The member's name.
    pub name: &'static str,
    marker: PhantomData<fn() -> (M, T)>,
}

impl<M, T> Expression<M, T> {
    /// The handle of the member `name`.
    pub const fn new(name: &'static str) -> Self {
        Expression {
            name,
            marker: PhantomData,
        }
    }
}

impl<M: BridgeModel, T> Expression<M, T> {
    /// The member's metadata. Panics when `M` does not describe a member of that name, which a
    /// generated handle always does.
    pub fn meta(&self) -> &'static ExpressionMeta {
        M::expression_meta(self.name)
            .unwrap_or_else(|| panic!("{} has no expression member {}", M::LABEL, self.name))
    }
}

// Written by hand: a derive would ask `M` and `T` for the same traits.
macro_rules! handle_impls {
    ($handle:ident) => {
        impl<M, T> Clone for $handle<M, T> {
            fn clone(&self) -> Self {
                *self
            }
        }

        impl<M, T> Copy for $handle<M, T> {}

        impl<M, T> PartialEq for $handle<M, T> {
            fn eq(&self, other: &Self) -> bool {
                self.name == other.name
            }
        }

        impl<M, T> Eq for $handle<M, T> {}
    };
}

handle_impls!(Field);
handle_impls!(Rel);
handle_impls!(Expression);

impl<M: BridgeModel, T> fmt::Debug for Field<M, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Field({}.{})", M::LABEL, self.name)
    }
}

impl<M: BridgeModel, T> fmt::Debug for Expression<M, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Expression({}.{})", M::LABEL, self.name)
    }
}

impl<M: BridgeModel, Target: BridgeModel> fmt::Debug for Rel<M, Target> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Rel({}.{} -> {})", M::LABEL, self.name, Target::LABEL)
    }
}
