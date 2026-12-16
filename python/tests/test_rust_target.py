import re
import tomllib

import pytest
from django.core.management import CommandError, call_command
from django.db import models

from django_orm_bridge.export import describe
from django_orm_bridge.targets import TargetError, get_target
from django_orm_bridge.targets.rust.types import UnmappedField
from tests.helpers import BRIDGE, REPO, cargo, field, render


class MyDuration(models.DurationField):
    """A project field class: mapped through the MRO when its base is mapped."""


@pytest.fixture
def desc():
    return describe()


@pytest.fixture
def t():
    return get_target("rust")


def test_types(desc, t):
    assert t.rust_type(field(desc, "shop.Shop", "logo_url")) == "Option<String>"
    assert t.rust_type(field(desc, "shop.Shop", "location")) == "django_orm_bridge::Geometry"
    assert 'select_as = "bytea"' in " ".join(t.column_attrs(field(desc, "shop.Shop", "location")))
    assert t.rust_type(field(desc, "shop.Product", "shop_id")) == "i64"
    assert t.rust_type(field(desc, "shop.Shop", "last_ip")) == "Option<django_orm_bridge::types::IpNetwork>"
    assert t.rust_type(field(desc, "shop.Shop", "opened")) == "django_orm_bridge::types::DateTime"
    assert 'column_name = "logoUrl"' in t.column_attrs(field(desc, "shop.Shop", "logo_url"))


def test_unmapped_class_stops(settings):
    with pytest.raises(UnmappedField, match=r"no rust type for django.db.models.DurationField; add it to ORM_BRIDGE\['TYPES'\]\['rust'\]"):
        get_target("rust").rust_type({"class": "django.db.models.DurationField", "null": False, "model": "x.Y", "name": "d"})


def test_project_type_entries_win(settings):
    settings.ORM_BRIDGE = {"TYPES": {"rust": {"django.db.models.DurationField": {"rust": "i64", "attrs": [], "sample": "1"}}}}
    assert get_target("rust").rust_type({"class": "django.db.models.DurationField", "null": False}) == "i64"


def test_unknown_target(tmp_path):
    # library code raises TargetError; the command turns it into a CommandError with the same text
    with pytest.raises(TargetError, match=r"^unknown target 'x'; available: rust$"):
        get_target("x")
    with pytest.raises(CommandError, match=r"^unknown target 'x'; available: rust$"):
        call_command("orm_bridge", "generate", "--target", "x", "--out", str(tmp_path))


def test_unmapped_message_names_the_field(t):
    f = {"class": "django.db.models.JSONField", "null": False, "model": "shop.Shop", "name": "meta"}
    error = UnmappedField(f["model"], f["name"], f["class"])
    assert str(error) == ("shop.Shop.meta: no rust type for django.db.models.JSONField; "
                          "add it to ORM_BRIDGE['TYPES']['rust']")
    assert isinstance(error, TargetError)


def test_the_whole_type_map(desc, t):
    def rust(cls, **extra):
        return t.rust_type({"class": cls, "null": False, "model": "x.Y", "name": "f", **extra})

    expected = {
        "AutoField": "i32", "IntegerField": "i32", "PositiveIntegerField": "i32",
        "BigAutoField": "i64", "BigIntegerField": "i64", "PositiveBigIntegerField": "i64",
        "SmallAutoField": "i16", "SmallIntegerField": "i16", "PositiveSmallIntegerField": "i16",
        "CharField": "String", "TextField": "String", "FileField": "String", "ImageField": "String",
        "EmailField": "String", "URLField": "String", "SlugField": "String",
        "BooleanField": "bool", "FloatField": "f64", "BinaryField": "Vec<u8>",
        # the plain crates' types, through the support crate
        **{name: f"django_orm_bridge::types::{rust}" for name, rust in (
            ("DecimalField", "Decimal"), ("DateTimeField", "DateTime"), ("DateField", "Date"),
            ("TimeField", "Time"), ("UUIDField", "Uuid"), ("JSONField", "Json"),
            ("GenericIPAddressField", "IpNetwork"))},
    }
    for name, rust_type in expected.items():
        assert rust(f"django.db.models.{name}") == rust_type, name
    for name in ("GeometryField", "PointField", "PolygonField", "MultiPolygonField"):
        assert rust(f"django.contrib.gis.db.models.{name}", db_type="geometry(POINT,4326)") == \
            "django_orm_bridge::Geometry"
    assert t.rust_type(field(desc, "shop.Shop", "meta")) == "django_orm_bridge::types::Json"


def test_relations_take_the_type_of_the_column_they_point_to(desc, t):
    assert t.rust_type(field(desc, "shop.Category", "parent_id")) == "Option<String>"   # CharField pk
    assert t.rust_type(field(desc, "shop.Shop", "owner_id")) == "Option<i32>"          # one-to-one, auth AutoField
    assert t.rust_type(field(desc, "shop.Tagged", "content_type_id")) == "i32"


def test_unmapped_relation_target_names_the_target_class(t):
    f = {"class": "django.db.models.ForeignKey", "target_class": "django.db.models.DurationField",
         "null": False, "model": "x.Y", "name": "other_id"}
    with pytest.raises(UnmappedField, match=r"^x\.Y\.other_id: no rust type for django.db.models.DurationField;"):
        t.rust_type(f)


def test_project_entries_follow_the_mro(settings, t):
    settings.ORM_BRIDGE = {"TYPES": {"rust": {
        "django.db.models.DurationField": {"rust": "i64", "attrs": ['column_type = "BigInteger"'], "sample": "7"},
    }}}
    f = {"class": f"{__name__}.MyDuration", "null": True, "model": "x.Y", "name": "d", "column": "d", "pk": False}
    assert t.rust_type(f) == "Option<i64>"
    assert t.column_attrs(f) == ['column_type = "BigInteger"']
    assert t.sample(f, 3) == "Some(7)"


def test_project_entries_win_over_built_in_ones(settings, t):
    settings.ORM_BRIDGE = {"TYPES": {"rust": {
        "django.db.models.CharField": {"rust": "MyText", "attrs": [], "sample": "MyText::default()"},
    }}}
    # URLField's own class has no entry; its base CharField has a project one
    assert t.rust_type({"class": "django.db.models.URLField", "null": False}) == "MyText"


def test_incomplete_project_entry_stops(settings, t):
    settings.ORM_BRIDGE = {"TYPES": {"rust": {"django.db.models.DurationField": {"rust": "i64"}}}}
    with pytest.raises(TargetError, match=r"ORM_BRIDGE\['TYPES'\]\['rust'\]\['django.db.models.DurationField'\] "
                                          r"needs the keys 'rust', 'attrs' and 'sample'"):
        t.rust_type({"class": "django.db.models.DurationField", "null": False})


def test_geography_columns_take_the_geometry_type_cast_as_geography(t):
    f = {"class": "django.contrib.gis.db.models.PointField", "db_type": "geography(POINT,4326)",
         "null": False, "model": "x.Y", "name": "where", "column": "where", "pk": False}
    assert t.rust_type(f) == "django_orm_bridge::Geometry"
    assert t.column_attrs(f) == ['column_type = "custom(\\"geography\\")"', 'select_as = "bytea"',
                                 'save_as = "geography"']


@pytest.mark.parametrize("db_type", ["geometry(POINTZ,4326)", "geography(POLYGONM,4326)", "geometry(POINTZM,4326)"])
def test_columns_with_more_than_two_dimensions_stop(t, db_type):
    f = {"class": "django.contrib.gis.db.models.PointField", "db_type": db_type, "null": False, "model": "x.Y",
         "name": "where"}
    with pytest.raises(TargetError, match=rf"^x\.Y\.where: {re.escape(db_type)} columns are not supported; "
                                          r"django_orm_bridge::Geometry holds 2D geometries only$"):
        t.rust_type(f)


def test_other_spatial_columns_stop(t):
    f = {"class": "django.contrib.gis.db.models.GeometryField", "db_type": "raster", "null": False, "model": "x.Y",
         "name": "r"}
    with pytest.raises(TargetError, match=r"^x\.Y\.r: raster columns are not supported; only geometry\(<type>,<srid>\) "
                                          r"and geography\(<type>,<srid>\)$"):
        t.rust_type(f)


def test_column_attrs(desc, t):
    assert t.column_attrs(field(desc, "shop.Shop", "id")) == ["primary_key"]
    assert t.column_attrs(field(desc, "shop.Category", "slug")) == ["primary_key", "auto_increment = false"]
    assert t.column_attrs(field(desc, "shop.Shop", "name")) == []
    assert t.column_attrs(field(desc, "shop.Shop", "logo_url")) == ['column_name = "logoUrl"']
    assert t.column_attrs(field(desc, "shop.Shop", "location")) == [
        'column_type = "custom(\\"geometry\\")"', 'select_as = "bytea"', 'save_as = "geometry"']


# The Rust reference's keyword table (2024 edition): strict, then reserved.
STRICT = """as break const continue crate else enum extern false fn for if impl in let loop match mod move
            mut pub ref return self Self static struct super trait true type unsafe use where while
            async await dyn""".split()
RESERVED = "abstract become box do final macro override priv typeof unsized virtual yield try gen".split()


def test_a_key_whose_class_cannot_be_imported_stops(settings, t):
    settings.ORM_BRIDGE = {"TYPES": {"rust": {"nowhere.Key": {"rust": "i64", "attrs": [], "sample": "1"}}}}
    f = {"class": "nowhere.Key", "null": False, "model": "x.Y", "name": "id", "column": "id", "pk": True}
    with pytest.raises(TargetError, match=r"^x\.Y\.id: cannot import nowhere\.Key to tell whether the key is generated"):
        t.column_attrs(f)


def test_rust_names(t):
    assert t.rust_name("title") == "title"
    assert t.rust_name("mod") == "r#mod"
    for keyword in STRICT + RESERVED:
        if keyword not in ("self", "Self", "super", "crate"):
            assert t.rust_name(keyword) == f"r#{keyword}", keyword
    assert t.rust_name("union") == "union"    # a weak keyword is an identifier
    for name in ("self", "Self", "super", "crate"):
        with pytest.raises(TargetError, match=rf"^shop\.Shop\.{name}: no rust name for '{name}'; rename the field"):
            t.rust_name(name, "shop.Shop")


def test_samples(desc, t):
    def sample(label, name, n=1):
        return t.sample(field(desc, label, name), n)

    assert sample("shop.Shop", "name") == '"1".to_string()'
    assert sample("shop.Shop", "type", 2) == 'Some("2".to_string())'
    assert sample("shop.Shop", "location", 2) == "django_orm_bridge::Geometry::point(2.0, 2.5, 4326)"
    assert sample("shop.Shop", "last_ip", 1) == 'Some("10.0.0.2".parse::<IpNetwork>().unwrap())'
    assert sample("shop.Shop", "meta") == "serde_json::json!({})"
    assert sample("shop.Shop", "opened", 3) == \
        'django_orm_bridge::types::DateTime::parse_from_rfc3339("2000-01-04T00:00:00+00:00").unwrap()'
    assert sample("shop.Product", "price_cents", 4) == "4"
    assert sample("shop.Product", "shop_id", 4) == "4"
    assert sample("shop.Category", "parent_id", 4) == 'Some("4".to_string())'
    assert sample("shop.Category", "slug", 4) == '"4".to_string()'


def test_samples_of_every_built_in_type(t):
    def sample(cls, n, **extra):
        return t.sample({"class": cls, "null": False, "model": "x.Y", "name": "f", "max_length": None, **extra}, n)

    assert sample("django.db.models.BooleanField", 0) == "false"
    assert sample("django.db.models.BooleanField", 1) == "true"
    assert sample("django.db.models.FloatField", 2) == "2.5"
    assert sample("django.db.models.DecimalField", 7, db_type="numeric(5, 2)") == "Decimal::new(7, 2)"
    assert sample("django.db.models.DateField", 31) == "Date::from_ymd_opt(2000, 2, 1).unwrap()"
    assert sample("django.db.models.TimeField", 3661) == "Time::from_hms_opt(1, 1, 1).unwrap()"
    assert sample("django.db.models.UUIDField", 5) == "Uuid::from_u128(5)"
    assert sample("django.db.models.BinaryField", 5) == "5u64.to_be_bytes().to_vec()"
    assert sample("django.db.models.SmallIntegerField", 5) == "5"


def test_samples_are_distinct_and_respect_max_length(t):
    def sample(n, max_length):
        return t.sample({"class": "django.db.models.CharField", "null": False, "model": "x.Y", "name": "code",
                         "max_length": max_length}, n)

    assert sample(5, 2) == '"5".to_string()'
    assert sample(35, 1) == '"z".to_string()'           # base 36: one character holds 36 values
    assert len({sample(n, 2) for n in range(200)}) == 200
    with pytest.raises(TargetError, match=r"^x\.Y\.code: no sample 36 fits max_length 1"):
        sample(36, 1)


def test_samples_that_stop(t):
    assert t.sample({"class": "django.contrib.gis.db.models.PolygonField", "db_type": "geometry(POLYGON,4326)",
                     "null": False, "model": "x.Y", "name": "area"}, 1) == \
        'django_orm_bridge::Geometry::from_wkt("POLYGON((1 1, 2 1, 2 2, 1 1))", 4326).unwrap()'
    with pytest.raises(TargetError, match=r"^x\.Y\.t: no sample 86400 fits a time of day"):
        t.sample({"class": "django.db.models.TimeField", "null": False, "model": "x.Y", "name": "t"}, 86400)
    with pytest.raises(TargetError, match=r"^x\.Y\.amount: cannot read the precision of numeric"):
        t.sample({"class": "django.db.models.DecimalField", "db_type": "numeric",
                  "null": False, "model": "x.Y", "name": "amount"}, 1)


def test_the_base_target_does_not_render(t):
    from django_orm_bridge.targets import Target

    with pytest.raises(NotImplementedError):
        Target().render({}, crate_name="x", bridge_crate="{}")


# --- one struct: serde always, SeaORM by feature --------------------------------------------------


@pytest.fixture
def rendered(desc):
    files = render(desc)
    return {**files.once, **files.always}


def test_model_derives_serde_always_and_seaorm_by_feature(rendered):
    text = rendered["src/generated/shop/product.rs"]
    assert "#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]" in text
    assert '#[cfg_attr(feature = "seaorm", derive(sea_orm::DeriveEntityModel))]' in text
    assert "use sea_orm::entity::prelude::*;" not in text.split("#[cfg(feature")[0]


def test_keyword_field_keeps_its_django_name_in_json(rendered):
    assert '#[serde(rename = "type")]\n    pub r#type' in rendered["src/generated/shapes/place.rs"]


def test_no_field_type_comes_from_seaorm(rendered):
    for path, text in rendered.items():
        # the app modules (`mod.rs`) hold no model
        if path.startswith("src/generated/") and path.endswith(".rs") and "pub struct Model" in text:
            head = text.split("pub struct Model")[1].split("}")[0]
            assert "DateTimeWithTimeZone" not in head and "sea_orm::prelude" not in head, path


def test_cargo_features(rendered):
    cargo = tomllib.loads(rendered["Cargo.toml"])
    assert cargo["features"] == {"default": [], "seaorm": ["dep:sea-orm", "django_orm_bridge/seaorm"],
                                 "remote": ["django_orm_bridge/remote"],
                                 "remote-tokio": ["remote", "django_orm_bridge/remote-tokio"],
                                 "remote-web": ["remote", "django_orm_bridge/remote-web"]}
    assert cargo["dependencies"]["sea-orm"]["optional"] is True


def test_the_only_dev_dependency_is_the_test_runtime(rendered):
    assert list(tomllib.loads(rendered["Cargo.toml"])["dev-dependencies"]) == ["tokio"]


def test_cargo_names_the_support_crate_without_features(rendered):
    cargo = tomllib.loads(rendered["Cargo.toml"])
    assert cargo["dependencies"]["django_orm_bridge"] == tomllib.loads(f"x = {BRIDGE}")["x"]
    assert cargo["dependencies"]["serde"] == {"version": "1", "features": ["derive"]}


def test_a_bridge_crate_with_features_is_kept_as_given(desc):
    bridge = '{ path = "/x", features = ["seaorm"] }'
    cargo = tomllib.loads(get_target("rust").render(desc, crate_name="x", bridge_crate=bridge).once["Cargo.toml"])
    assert cargo["dependencies"]["django_orm_bridge"] == {"path": "/x", "features": ["seaorm"]}


@pytest.mark.parametrize("bridge", [
    "{ path = ", "path = 'x'", "1", "[1]", '{ path = "x" }\n[features]', '{ path = "x" }\nseaorm = []',
    '{ path = "x" } # x\r', '{ path = "x" }\ny = 1', '{ path = "x", features = 5 }',
    '{ path = "x", features = "seaorm" }',
])
def test_a_bridge_crate_that_is_not_one_toml_value_stops(desc, bridge):
    with pytest.raises(TargetError, match=r"^--bridge-crate must be one line holding a TOML inline table or a "
                                          r"version string"):
        get_target("rust").render(desc, crate_name="x", bridge_crate=bridge)


def test_a_bridge_crate_that_is_a_version_string(desc):
    rendered = get_target("rust").render(desc, crate_name="x", bridge_crate='"0.1.0"')
    assert tomllib.loads(rendered.once["Cargo.toml"])["dependencies"]["django_orm_bridge"] == "0.1.0"
    assert rendered.warnings == []


def test_the_command_rejects_a_bridge_crate_of_two_lines(tmp_path):
    with pytest.raises(CommandError, match=r"^--bridge-crate must be one line"):
        call_command("orm_bridge", "generate", "--target", "rust", "--out", str(tmp_path),
                     "--bridge-crate", '{ path = "x" }\n[workspace]')
    assert not (tmp_path / "Cargo.toml").exists()


def test_a_bridge_crate_that_enables_seaorm_warns(tmp_path, capsys):
    call_command("orm_bridge", "generate", "--target", "rust", "--out", str(tmp_path),
                 "--bridge-crate", '{ path = "x", features = ["seaorm"] }')
    err = capsys.readouterr().err
    assert "warning: --bridge-crate enables the support crate's feature seaorm: the crate's default build is " \
           "then not database-free" in err
    call_command("orm_bridge", "generate", "--target", "rust", "--out", str(tmp_path / "b"), "--bridge-crate", BRIDGE)
    assert "warning" not in capsys.readouterr().err


def test_seaorm_items_are_behind_the_feature(rendered):
    text = rendered["src/generated/shop/product.rs"]
    assert '#[cfg(feature = "seaorm")]\nuse sea_orm::entity::prelude::*;' in text
    assert '#[cfg(feature = "seaorm")]\n#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]\npub enum Relation' in text
    for item in ("pub fn apply_write_defaults", "pub async fn insert_many", "pub fn update_many",
                 "pub async fn delete_cascade", "pub(crate) fn collect", "async fn collect_unvisited",
                 "impl Related<"):
        assert f'#[cfg(feature = "seaorm")]\n{item}' in text, item
    shop = rendered["src/generated/shop/shop.rs"]
    assert '#[cfg(feature = "seaorm")]\npub fn product_count_expr()' in shop
    # the shared members are plain
    assert '#[cfg(feature = "seaorm")]\npub trait' not in shop and "pub trait ShopShared" in shop


def test_field_attributes_go_through_cfg_attr(rendered):
    text = rendered["src/generated/shop/shop.rs"]
    assert '    #[cfg_attr(feature = "seaorm", sea_orm(primary_key))]\n    pub id: i64,\n' in text
    assert ('    #[cfg_attr(\n        feature = "seaorm",\n        sea_orm(column_type = "custom(\\"geometry\\")", '
            'select_as = "bytea", save_as = "geometry")\n    )]\n    pub location: django_orm_bridge::Geometry,\n') in text
    assert ('    #[serde(with = "django_orm_bridge::serde_ip::option")]\n'
            '    pub last_ip: Option<django_orm_bridge::types::IpNetwork>,\n') in text
    assert "    pub opened: django_orm_bridge::types::DateTime,\n" in text


def test_schema_version_is_plain(rendered):
    text = rendered["src/schema_version.rs"]
    assert "use django_orm_bridge::SchemaVersion;" in text
    assert "cfg(" not in text


def test_generated_tests_that_need_a_database_are_behind_the_feature(rendered):
    for name in ("smoke", "parity"):
        lines = rendered[f"tests/{name}.rs"].splitlines()
        assert lines[0].startswith("// Generated by django_orm_bridge.")
        assert lines[2] == '#![cfg(feature = "seaorm")]', name
    assert "cfg(feature" not in rendered["tests/serde.rs"]


def test_the_serde_test_reads_every_model(rendered, desc):
    text = rendered["tests/serde.rs"]
    assert text.startswith("// Generated by django_orm_bridge.")
    for m in desc["models"]:
        assert f'"{m["app"]}.{m["name"]}" => ' in text, m["name"]
    assert '"shapes.Mod" => round_trip::<models::shapes::mod_::Model>(row, |_| Vec::new()),' in text
    # the f64 fields' bits, compared with those Python held
    assert ('"shapes.Reading" => round_trip::<models::shapes::reading::Model>(row, '
            '|m| vec![("value", Some(m.value.to_bits())), ("maybe", m.maybe.map(f64::to_bits))]),') in text


def test_the_custom_file_keeps_seaorm_behind_the_feature(rendered):
    text = rendered["src/custom/shop/shop.rs"]
    assert text.split("#[cfg(feature")[0].count("sea_orm") == 0


def test_seaorm_is_still_a_target_name(desc):
    assert get_target("seaorm") is get_target("rust")


def test_project_types_under_seaorm_are_still_read(settings, t):
    settings.ORM_BRIDGE = {"TYPES": {"seaorm": {"django.db.models.DurationField": {"rust": "i64", "attrs": [], "sample": "1"}}}}
    assert t.rust_type({"class": "django.db.models.DurationField", "null": False}) == "i64"


@pytest.mark.rust
def test_a_crate_without_models_compiles(tmp_path, desc):
    from django_orm_bridge.generate import write

    rendered = render({**desc, "models": []})
    assert "// the crate has no model" in rendered.always["tests/serde.rs"]
    write(rendered, tmp_path)
    for build in ((), ("--features", "seaorm")):
        result = cargo(tmp_path, "clippy", "--all-targets", *build, "--", "-D", "warnings", bridge_path=REPO / "rust")
        assert result.returncode == 0, result.stderr
        assert "warning" not in result.stderr, result.stderr


def test_every_datetime_and_time_field_writes_django_text(desc, rendered):
    """chrono's own serde writes `Z` for UTC and three-digit fractions; Django writes `+00:00` and six."""
    seen = 0
    for m in desc["models"]:
        text = rendered[f"src/generated/{_module_path(m)}.rs"]
        for f in m["fields"]:
            module = {"django.db.models.DateTimeField": "serde_datetime",
                      "django.db.models.TimeField": "serde_time"}.get(f["class"])
            if module is None:
                continue
            seen += 1
            with_ = f"django_orm_bridge::{module}" + ("::option" if f["null"] else "")
            name = get_target("rust").rust_name(f["name"])
            assert re.search(rf'#\[serde\((rename = "[^"]*", )?with = "{with_}"\)\]\n    pub {re.escape(name)}: ', text), \
                (m["name"], f["name"])
    assert seen >= 6


def _module_path(m) -> str:
    from django_orm_bridge.targets.rust.crate import _module

    label = f"{m['app']}.{m['name']}"
    return f"{_module(m['app'], label).removeprefix('r#')}/{_module(m['name'], label).removeprefix('r#')}"


def test_every_decimal_field_writes_text_at_its_scale(desc, rendered):
    """rust_decimal's own serde follows the features other crates enable (`serde-with-float` writes
    numbers): every decimal field names the support crate's text form, at the column's scale."""
    seen = 0
    for m in desc["models"]:
        text = rendered[f"src/generated/{_module_path(m)}.rs"]
        for f in m["fields"]:
            if get_target("rust").rust_type({**f, "model": f"{m['app']}.{m['name']}"}).removeprefix("Option<") \
                    .removesuffix(">") != "django_orm_bridge::types::Decimal":
                continue
            seen += 1
            places = re.fullmatch(r"numeric\(\d+, ?(\d+)\)", f["db_type"])[1]
            module = "django_orm_bridge::serde_decimal" + ("::option" if f["null"] else "")
            name = get_target("rust").rust_name(f["name"])
            assert (f'#[serde(serialize_with = "{module}::serialize::<{places}, _>", '
                    f'deserialize_with = "{module}::deserialize")]\n    pub {name}: ') in text, (m["name"], f["name"])
    assert seen >= 1


def test_a_nullable_decimal_carries_it_too():
    desc = describe()
    defaults = next(m for m in desc["models"] if m["name"] == "Defaults")
    price = next(f for f in defaults["fields"] if f["name"] == "price")
    defaults["fields"].append({**price, "name": "maybe", "column": "maybe", "null": True,
                               "db_type": "numeric(12, 3)"})
    text = render(desc).always["src/generated/shapes/defaults.rs"]
    assert ('#[serde(serialize_with = "django_orm_bridge::serde_decimal::option::serialize::<3, _>", '
            'deserialize_with = "django_orm_bridge::serde_decimal::option::deserialize")]\n'
            '    pub maybe: Option<django_orm_bridge::types::Decimal>,') in text


@pytest.mark.parametrize(("serde_with", "expected"), [
    ("my_crate::money", ['with = "my_crate::money"']),
    (None, []),
])
def test_a_project_decimal_type_takes_its_own_serde_module(settings, t, serde_with, expected):
    entry = {"rust": "django_orm_bridge::types::Decimal", "attrs": [], "sample": "Default::default()"}
    if serde_with:
        entry["serde_with"] = serde_with
    settings.ORM_BRIDGE = {"TYPES": {"rust": {"django.db.models.DecimalField": entry}}}
    # a db_type the built-in helper could not read the scale of: not needed here
    f = {"class": "django.db.models.DecimalField", "null": False, "model": "x.Y", "name": "price",
         "db_type": "money"}
    from django_orm_bridge.targets.rust.types import serde_attrs

    assert serde_attrs(f, "price") == expected


# --- the model's interface, metadata and field handles ---------------------------------------------


def test_the_metadata_of_a_model(rendered):
    text = rendered["src/generated/shop/product.rs"]
    assert ("impl django_orm_bridge::BridgeModel for Model {\n"
            "    type Pk = i64;\n"
            "    type New = New;\n"
            "    type Changes = Changes;\n"
            '    const LABEL: &\'static str = "shop.Product";\n'
            '    const TABLE: &\'static str = "shop_product";\n'
            '    const PK: &\'static str = "id";\n') in text
    assert "    fn pk(&self) -> i64 {\n        self.id\n    }\n" in text


def test_fields_are_described_in_the_order_of_the_description(desc, rendered):
    for m in desc["models"]:
        text = rendered[f"src/generated/{m['app']}/{snake_module(m)}.rs"]
        assert list(field_metas(text)) == [f["name"] for f in m["fields"]], m["name"]


def field_metas(text):
    """name -> (column, kind, nullable) of the FIELDS of a rendered model, in order."""
    block = text.split("const FIELDS")[1].split("const RELATIONS")[0]
    return {m[0]: m[1:] for m in re.findall(
        r'django_orm_bridge::FieldMeta::new\(\s*"([^"]*)",\s*"([^"]*)",\s*'
        r'django_orm_bridge::FieldKind::(\w+(?: \{[^}]*\})?),\s*(true|false),?\s*\)', block)}


def max_lengths(text):
    """name -> the `.max_length(n)` of each FIELDS entry of a rendered model, or None."""
    block = text.split("const FIELDS")[1].split("const RELATIONS")[0]
    found = {}
    for chunk in block.split("django_orm_bridge::FieldMeta::new(")[1:]:
        name = re.match(r'\s*"([^"]*)"', chunk)[1]
        length = re.search(r"\)\s*\.max_length\((\d+)\)", chunk)
        found[name] = int(length[1]) if length else None
    return found


def test_a_field_carries_django_max_length(desc, rendered):
    # a front's form can know the limit Django validates
    for m in desc["models"]:
        text = rendered[f"src/generated/{m['app']}/{snake_module(m)}.rs"]
        assert max_lengths(text) == {f["name"]: f["max_length"] for f in m["fields"]}, m["name"]
    product = max_lengths(rendered["src/generated/shop/product.rs"])
    assert product["title"] == 64 and product["id"] is None and product["note"] is None


def auto_fields(text):
    """name -> "auto_now", "auto_now_add" or None of each FIELDS entry of a rendered model."""
    block = text.split("const FIELDS")[1].split("const RELATIONS")[0]
    found = {}
    for chunk in block.split("django_orm_bridge::FieldMeta::new(")[1:]:
        name = re.match(r'\s*"([^"]*)"', chunk)[1]
        marks = re.findall(r"\.(auto_now|auto_now_add)\(\)", chunk)
        assert len(marks) <= 1, (name, marks)
        found[name] = marks[0] if marks else None
    return found


def test_a_field_says_when_the_store_sets_it(desc, rendered):
    # 0.5.1: under a policy that makes it read-only, a `save` of the data API ignores such a field
    seen = set()
    for m in desc["models"]:
        text = rendered[f"src/generated/{m['app']}/{snake_module(m)}.rs"]
        expected = {f["name"]: "auto_now" if f["auto_now"] else "auto_now_add" if f["auto_now_add"] else None
                    for f in m["fields"]}
        assert auto_fields(text) == expected, m["name"]
        seen |= set(expected.values())
    assert seen == {None, "auto_now", "auto_now_add"}
    shop = auto_fields(rendered["src/generated/shop/shop.rs"])
    assert (shop["opened"], shop["changed"], shop["name"]) == ("auto_now_add", "auto_now", None)


def snake_module(m):
    from django_orm_bridge.targets.rust.crate import _module

    return _module(m["name"], "").removeprefix("r#")


def test_field_kinds_follow_the_type_table(rendered):
    shop = rendered["src/generated/shop/shop.rs"]
    defaults = rendered["src/generated/shapes/defaults.rs"]

    def kind(text, name):
        return field_metas(text)[name][1]

    assert [kind(shop, n) for n in ("id", "name", "location", "opened", "meta", "last_ip", "logo", "owner_id")] == [
        "Int { bits: 64 }", "Text", "Geometry { geography: false, srid: 4326 }", "DateTime", "Json", "Ip", "File",
        "Int { bits: 32 }"]   # owner_id: auth.User's AutoField
    assert [kind(defaults, n) for n in ("price", "day", "ref")] == ["Decimal { scale: 2 }", "Date", "Uuid"]
    assert kind(rendered["src/generated/shapes/place.rs"], "location") == "Geometry { geography: true, srid: 4326 }"
    assert kind(rendered["src/generated/shop/category.rs"], "parent_id") == "Text"   # a key to a slug
    assert kind(rendered["src/generated/shapes/reading.rs"], "maybe") == "Float"


def test_a_class_the_project_maps_is_of_kind_other(settings):
    from django_orm_bridge.targets.rust.types import field_kind

    f = {"class": "django.db.models.DurationField", "null": False, "model": "x.Y", "name": "d"}
    settings.ORM_BRIDGE = {"TYPES": {"rust": {"django.db.models.DurationField": {"rust": "i64", "attrs": [],
                                                                                    "sample": "1"}}}}
    assert field_kind(f) == "django_orm_bridge::FieldKind::Other"
    # a subclass of a built-in class the project does not map takes the built-in kind
    assert field_kind({**f, "class": "django.db.models.SlugField"}) == "django_orm_bridge::FieldKind::Text"


def relation_metas(text):
    """name -> (name, kind, target, field, column, target_field, target_column, through, target path)."""
    block = text.split("const RELATIONS")[1].split("const EXPRESSIONS")[0]
    found = {}
    for chunk in block.split("django_orm_bridge::RelationMeta::new(")[1:]:
        head = re.match(r'\s*"([^"]*)",\s*django_orm_bridge::RelationKind::(\w+),\s*"([^"]*)",\s*<([\w:]+)::Model as',
                        chunk)
        on = re.search(r'\.on\(\s*"([^"]*)",\s*"([^"]*)",\s*"([^"]*)",\s*"([^"]*)",?\s*\)', chunk)
        through = re.search(r'Through::new\(\s*"([^"]*)",\s*"([^"]*)",\s*\("([^"]*)", "([^"]*)"\),\s*'
                            r'\("([^"]*)", "([^"]*)"\)', chunk)
        found[head[1]] = (head[1], head[2], head[3], *on.groups(), through and through.groups(), head[4])
    return found


def test_every_relation_of_the_description_is_described(desc, rendered):
    shop = relation_metas(rendered["src/generated/shop/shop.rs"])
    assert shop["owner"][1:7] == ("OneToOne", "auth.User", "owner_id", "owner_id", "id", "id")
    assert shop["products"][1:7] == ("Reverse", "shop.Product", "id", "id", "shop_id", "shop_id")
    assert shop["categories"][1:7] == ("ManyToMany", "shop.Category", "id", "id", "slug", "slug")
    assert shop["categories"][7] == ("shop.Shop_categories", "shop_shop_categories", "shop_id", "shop_id",
                                     "category_id", "category_id")
    # the other side of the many-to-many, through the same table the other way round
    category = relation_metas(rendered["src/generated/shop/category.rs"])
    assert category["shops"][1:7] == ("ManyToMany", "shop.Shop", "slug", "slug", "id", "id")
    assert category["shops"][7][2:] == ("category_id", "category_id", "shop_id", "shop_id")
    assert category["parent"][1:7] == ("ForeignKey", "shop.Category", "parent_id", "parent_id", "slug", "slug")
    assert category["children"][1:7] == ("Reverse", "shop.Category", "slug", "slug", "parent_id", "parent_id")
    # an explicit through model with a second relation to one side; a symmetrical many-to-many
    person = relation_metas(rendered["src/generated/shapes/person.rs"])
    assert (person["clubs"][7][2], person["clubs"][7][4]) == ("person_id", "club_id")
    assert person["friends"][7][2] == "from_person_id"
    assert "person_set" in relation_metas(rendered["src/generated/shapes/club.rs"])
    assert relation_metas(rendered["src/generated/shapes/token.rs"])["profile"][1] == "ReverseOneToOne"
    # one per forward, reverse and many-to-many relation of the description, each with a handle
    for m in desc["models"]:
        text = rendered[f"src/generated/{m['app']}/{snake_module(m)}.rs"]
        names = ([r["name"] for r in m["relations"]] + [r["name"] for r in m["reverse"]]
                 + [r["name"] for r in m["many_to_many"]]
                 + [o["related_name"] for other in desc["models"] for o in other["many_to_many"]
                    if o["to"] == f"{m['app']}.{m['name']}" and o["related_name"]])
        assert sorted(relation_metas(text)) == sorted(names), m["name"]
        handles = re.findall(r'pub const \w+: Rel<Model, [\w:]+> = Rel::new\("([^"]*)"\);', text)
        assert sorted(handles) == sorted(names), m["name"]


def test_field_handles_have_the_struct_fields_types(rendered):
    text = rendered["src/generated/shop/shop.rs"]
    fields = text.split("pub mod fields {")[1]
    assert '    pub const ID: Field<Model, i64> = Field::new("id");\n' in fields
    assert '    pub const TYPE: Field<Model, Option<String>> = Field::new("type");\n' in fields   # a keyword
    assert '    pub const LOGO_URL: Field<Model, Option<String>> = Field::new("logo_url");\n' in fields
    assert ('    pub const PRODUCTS: Rel<Model, crate::generated::shop::product::Model> = '
            'Rel::new("products");\n') in fields
    assert '    pub const MATCH: Field<Model, String> = Field::new("match");' in rendered["src/generated/shapes/token.rs"]
    # a model without relations imports no Rel
    assert "use django_orm_bridge::Field;\n" in rendered["src/generated/shapes/reading.rs"]


def test_handle_names_are_upper_snake_and_never_collide():
    from django_orm_bridge.targets.rust.interface import handle_names

    assert handle_names(["price_cents", "logoUrl", "type", "shop_id", "shop"]) == [
        "PRICE_CENTS", "LOGO_URL", "TYPE", "SHOP_ID", "SHOP"]
    # a relation whose name a field's took yields: fields come first
    assert handle_names(["Products", "products", "products_"]) == ["PRODUCTS", "PRODUCTS_", "PRODUCTS__"]


def test_a_relation_named_as_a_fields_handle_still_generates(desc):
    shop = next(m for m in desc["models"] if m["name"] == "Shop")
    meta = next(f for f in shop["fields"] if f["name"] == "meta")
    meta["name"] = "Products"   # Django allows it: the reverse accessor is `products`
    text = render(desc).always["src/generated/shop/shop.rs"]
    assert 'pub const PRODUCTS: Field<Model, django_orm_bridge::types::Json> = Field::new("Products");' in text
    assert 'pub const PRODUCTS_: Rel<Model, crate::generated::shop::product::Model> = Rel::new("products");' in text


def test_unusual_keys(rendered):
    # a string key, a UUID key, a one-to-one key, a key that is a parent link
    assert "    type Pk = String;\n" in rendered["src/generated/shop/category.rs"]
    assert "    fn pk(&self) -> String {\n        self.slug.clone()\n    }" in rendered["src/generated/shop/category.rs"]
    token = rendered["src/generated/shapes/token.rs"]
    assert "    type Pk = django_orm_bridge::types::Uuid;\n" in token and "        self.id\n" in token
    profile = rendered["src/generated/shapes/profile.rs"]
    assert ("    type Pk = django_orm_bridge::types::Uuid;\n" in profile
            and "    const PK: &'static str = \"token_id\";\n" in profile)
    assert "    const PK: &'static str = \"base_ptr_id\";\n" in rendered["src/generated/shapes/child.rs"]


def test_the_interface_trait(rendered):
    text = rendered["src/generated/shop/shop.rs"]
    assert ("pub trait ShopLike {\n"
            "    fn id(&self) -> i64;\n"
            "    fn name(&self) -> &str;\n"
            "    fn r#type(&self) -> Option<&str>;\n"
            "    fn location(&self) -> &django_orm_bridge::Geometry;\n"
            "    fn opened(&self) -> django_orm_bridge::types::DateTime;\n"
            "    fn changed(&self) -> django_orm_bridge::types::DateTime;\n"
            "    fn meta(&self) -> &django_orm_bridge::types::Json;\n"
            "    fn last_ip(&self) -> Option<django_orm_bridge::types::IpNetwork>;\n"
            "    fn logo(&self) -> Option<&str>;\n"
            "    fn logo_url(&self) -> Option<&str>;\n"
            "    fn owner_id(&self) -> Option<i32>;\n"
            "\n    /// The auth.User of `owner`") in text
    assert "impl ShopLike for Model {\n" in text
    assert "    fn r#type(&self) -> Option<&str> {\n        self.r#type.as_deref()\n    }\n" in text
    assert "    fn location(&self) -> &django_orm_bridge::Geometry {\n        &self.location\n    }\n" in text
    assert "    fn opened(&self) -> django_orm_bridge::types::DateTime {\n        self.opened\n    }\n" in text
    # not sealed: nothing but the trait itself is required of an implementation
    assert "pub trait ShopLike {" in text and "Sealed" not in text


def test_the_accessors_of_every_type():
    from django_orm_bridge.targets.rust.crate import _Entity
    from django_orm_bridge.targets.rust.interface import accessor

    entity = _Entity({"name": "M"}, "x.M", "x", "m")

    def returns(cls, null=False, **extra):
        return accessor(entity, {"class": cls, "null": null, "name": "f", **extra})

    m = "django.db.models."
    assert returns(m + "IntegerField") == ("i32", "self.f")
    assert returns(m + "BooleanField", null=True) == ("Option<bool>", "self.f")
    assert returns(m + "CharField") == ("&str", "&self.f")
    assert returns(m + "TextField", null=True) == ("Option<&str>", "self.f.as_deref()")
    assert returns(m + "BinaryField") == ("&[u8]", "&self.f")
    assert returns(m + "BinaryField", null=True) == ("Option<&[u8]>", "self.f.as_deref()")
    assert returns(m + "JSONField", null=True) == ("Option<&django_orm_bridge::types::Json>", "self.f.as_ref()")
    for cls in ("DecimalField", "DateTimeField", "DateField", "TimeField", "UUIDField", "GenericIPAddressField"):
        rust = f"django_orm_bridge::types::{returns(m + cls)[0].rsplit('::', 1)[1]}"
        assert returns(m + cls) == (rust, "self.f"), cls


def test_a_name_starting_like_a_conversion_is_allowed_on_the_trait(rendered):
    text = rendered["src/generated/shapes/person_friends.rs"]
    assert "#[allow(clippy::wrong_self_convention)]\npub trait PersonFriendsLike {" in text
    assert "wrong_self_convention" not in rendered["src/generated/shop/product.rs"]


def test_shared_members_are_default_methods_on_the_interface(rendered):
    text = rendered["src/generated/shop/product.rs"]
    assert ("pub trait ProductShared: ProductLike {\n"
            "    fn label(&self) -> String {\n"
            '        format!("{} ({})", self.title(), django_orm_bridge::__private::py_float((self.price_cents() as f64) / '
            "(100i64 as f64)))\n    }\n") in text
    assert "Borrow" not in text and "self.title," not in text
    # no blanket implementation: each implementing type has its own impl
    assert "impl<T: ProductLike> ProductShared for T" not in text
    assert "impl ProductShared for Model {}" in rendered["src/custom/shop/product.rs"]


def test_the_generated_wrapper_still_reaches_the_generated_bodies(rendered):
    text = rendered["src/generated/shop/product.rs"]
    assert "pub struct Generated<'a, T = Model>(pub &'a T);\n" in text
    assert "impl<T: ProductLike> ProductLike for Generated<'_, T> {\n" in text
    assert "impl<T: ProductShared> ProductShared for Generated<'_, T> {}\n" in text
    assert ("impl<T: ProductShared> Generated<'_, T> {\n    pub fn label(&self) -> String {\n"
            "        <Self as ProductShared>::label(self)\n    }\n") in text
    # a native member is asked of the wrapped implementation
    shop = rendered["src/generated/shop/shop.rs"]
    assert ("impl<T: ShopShared> ShopShared for Generated<'_, T> {\n    fn score(&self) -> f64 {\n"
            "        self.0.score()\n    }\n}\n") in shop


def test_expression_members_are_described(rendered):
    text = rendered["src/generated/shop/shop.rs"]
    block = text.split("const EXPRESSIONS")[1].split("fn pk")[0]
    assert re.findall(r'ExpressionMeta::new\(\s*"(\w+)",\s*django_orm_bridge::FieldKind::(\w+(?: \{[^}]*\})?),'
                      r'\s*(\w+),?\s*\)', block) == [
        ("product_count", "Int { bits: 64 }", "false"), ("cheap_count", "Int { bits: 64 }", "false"),
        ("top_price", "Int { bits: 64 }", "true")]
    # and their typed handles
    assert ('pub mod expressions {\n    use django_orm_bridge::Expression;\n\n    use super::Model;\n\n'
            '    pub const PRODUCT_COUNT: Expression<Model, i64> = Expression::new("product_count");\n'
            '    pub const CHEAP_COUNT: Expression<Model, i64> = Expression::new("cheap_count");\n'
            '    pub const TOP_PRICE: Expression<Model, Option<i64>> = Expression::new("top_price");\n}') in text
    assert "pub mod expressions" not in rendered["src/generated/shop/product.rs"]
    assert ("    const EXPRESSIONS: &'static [django_orm_bridge::ExpressionMeta] = &[];\n"
            in rendered["src/generated/shop/product.rs"])


@pytest.mark.parametrize(("returns", "expected"), [
    ("int", ("Int { bits: 64 }", False)), ("float | None", ("Float", True)), ("None | str", ("Text", True)),
    ("Optional[bool]", ("Bool", True)), ("Decimal", ("Other", False)), ("int | str", ("Other", False)),
])
def test_the_kind_of_an_expression_member(returns, expected):
    from django_orm_bridge.targets.rust.interface import expression_kind

    assert expression_kind(returns) == expected


def test_a_relation_carries_the_fields_of_its_target(rendered):
    text = rendered["src/generated/shop/shop.rs"]
    assert ("            <crate::generated::shop::product::Model as django_orm_bridge::BridgeModel>::FIELDS,\n"
            in text)
    assert relation_metas(text)["products"][8] == "crate::generated::shop::product"


def test_a_description_of_an_older_format_is_refused(desc):
    # as 0.2 wrote it: format 1, no through_fields
    old = {**desc, "format": 1}
    for m in old["models"]:
        for m2m in m["many_to_many"]:
            m2m.pop("through_fields")
    with pytest.raises(TargetError, match=r"^the description has format 1, written by another version of "
                                          r"django_orm_bridge \(this one reads format 2: .*\); run `manage.py "
                                          r"orm_bridge export` again with this version$"):
        render(old)
    # a description that says it is current but lacks the names stops on them, naming the model
    with pytest.raises(TargetError, match=r"^auth\.Group\.permissions: the description does not name the relations "
                                          r"of the through model auth\.Group_permissions \(through_fields\): it was "
                                          r"written by a version before 0\.3"):
        render({**old, "format": 2})


# Field names that are methods `Model` has already (and `type`, a keyword): a model made of them,
# added to the description, with a shared member named `default` that reads `eq`.
TAKEN_FIELDS = ["clone", "eq", "ne", "fmt", "to_owned", "to_string", "serialize", "into", "try_into", "type_id",
                "borrow", "as_ref", "hash", "cmp", "partial_cmp", "get", "set", "try_get", "find_related",
                "find_linked", "into_active_model", "delete", "type"]

NAMES_TEST = r"""
use django_models::shapes::names::{self, NamesLike, NamesShared};

fn row() -> names::Model {
    let mut fields = serde_json::Map::new();
    fields.insert("id".into(), 1.into());
    for name in FIELDS {
        fields.insert(name.to_string(), format!("{name}!").into());
    }
    serde_json::from_value(serde_json::Value::Object(fields)).unwrap()
}

#[test]
fn the_methods_of_the_model_and_its_interface_meet_no_clash() {
    let m = row();
    // what Model has, with its interface and shared members in scope
    let copy = m.clone();
    assert!(m.eq(&copy) && !m.ne(&copy));
    assert!(format!("{m:?}").contains("clone!"));
    let owned: names::Model = m.to_owned();
    let into: names::Model = owned.clone().into();
    let _: Result<names::Model, _> = into.try_into();
    let _ = std::any::Any::type_id(&m);
    let _ = std::borrow::Borrow::<names::Model>::borrow(&m);
    assert_eq!(serde_json::to_value(&m).unwrap()["clone"], "clone!");
    assert_eq!(django_orm_bridge::BridgeModel::pk(&m), 1);
    // the accessors of those fields, with `_`; the struct fields keep the Django names
    assert_eq!((m.clone_(), m.eq_(), m.get_(), m.set_(), m.into_(), m.r#type()), ("clone!", "eq!", "get!", "set!", "into!", "type!"));
    assert_eq!(m.clone, "clone!");
    assert_eq!(names::fields::CLONE.name, "clone");
    // the member `default` reads `eq`
    assert_eq!(m.default_(), "eq!");
    assert_eq!(names::Generated(&m).default_(), "eq!");
}

#[cfg(feature = "seaorm")]
#[test]
fn seaorm_s_model_methods_too() {
    use sea_orm::ModelTrait;

    let m = row();
    assert_eq!(m.get(names::Column::Get), sea_orm::Value::String(Some(Box::new("get!".into()))));
    assert_eq!(m.get_(), "get!");
}
"""


def names_description(desc):
    place = next(m for m in desc["models"] if m["name"] == "Place")
    title = next(f for f in place["fields"] if f["name"] == "title")
    key = next(f for f in place["fields"] if f["name"] == "id")
    fields = [key] + [{**title, "name": n, "column": n} for n in TAKEN_FIELDS]
    member = {"name": "default", "kind": "shared", "rust": "generated", "returns": "str",
              "tree": {"op": "field", "name": "eq", "type": "str", "class": title["class"]}}
    names = {**place, "name": "Names", "table": "shapes_names", "pk": "id", "fields": fields, "relations": [],
             "many_to_many": [], "reverse": [], "members": [member]}
    return {**desc, "models": [*desc["models"], names]}


def test_accessors_of_taken_names_take_an_underscore(desc):
    text = render(names_description(desc)).always["src/generated/shapes/names.rs"]
    assert "    /// Reads the field `clone`: `Model` has a method `clone` already.\n    fn clone_(&self) -> &str;\n" in text
    assert "    fn r#type(&self) -> &str;\n" in text
    assert "    pub clone: String,\n" in text
    assert 'pub const CLONE: Field<Model, String> = Field::new("clone");' in text
    assert "    fn default_(&self) -> String {\n        self.eq_().to_string()\n    }\n" in text


@pytest.mark.rust
def test_a_model_of_taken_names_compiles_in_both_builds(tmp_path, desc):
    from django_orm_bridge.generate import write
    from tests.helpers import write_native_members

    write(render(names_description(desc)), tmp_path)
    write_native_members(tmp_path)
    fields = ", ".join(f'"{n}"' for n in TAKEN_FIELDS)
    (tmp_path / "tests/names.rs").write_text("// the conversions are the point here\n"
                                            "#![allow(clippy::useless_conversion)]\n\n"
                                            f"const FIELDS: &[&str] = &[{fields}];\n" + NAMES_TEST)
    for build, tests in (((), 1), (("--features", "seaorm"), 2)):
        result = cargo(tmp_path, "test", *build, "--test", "names", bridge_path=REPO / "rust", merged=True)
        assert result.returncode == 0, result.stdout
        assert f"test result: ok. {tests} passed" in result.stdout, result.stdout
        result = cargo(tmp_path, "clippy", "--all-targets", *build, "--", "-D", "warnings", bridge_path=REPO / "rust")
        assert result.returncode == 0, result.stderr


def test_a_key_column_takes_the_kind_of_the_target_field(desc, rendered):
    # a one-to-one key to a UUID key; a key to a char key
    assert field_metas(rendered["src/generated/shapes/profile.rs"])["token_id"][1] == "Uuid"
    assert field_metas(rendered["src/generated/shop/shop_categories.rs"])["category_id"][1] == "Text"
    # a key to a decimal key: the scale is the target field's, not read from the key's own column
    category = next(m for m in desc["models"] if m["name"] == "Category")
    slug = next(f for f in category["fields"] if f["name"] == "slug")
    slug.update({"class": "django.db.models.DecimalField", "db_type": "numeric(8, 3)", "max_length": None})
    for m in desc["models"]:
        for f in m["fields"]:
            if f.get("target_class") == "django.db.models.CharField" and f["name"] in ("parent_id", "category_id"):
                f.update({"target_class": "django.db.models.DecimalField", "db_type": "numeric(8, 2)"})
    files = render(desc).always
    assert field_metas(files["src/generated/shop/category.rs"])["parent_id"][1] == "Decimal { scale: 3 }"
    assert field_metas(files["src/generated/shop/shop_categories.rs"])["category_id"][1] == "Decimal { scale: 3 }"


def test_meta_ordering_is_carried_or_said_not_to_be(rendered):
    assert ("    const ORDERING: django_orm_bridge::DefaultOrdering = django_orm_bridge::DefaultOrdering::Keys(&["
            'django_orm_bridge::OrderMeta::new("maybe", false), django_orm_bridge::OrderMeta::new("value", true)]);'
            ) in rendered["src/generated/shapes/reading.rs"]
    assert ('django_orm_bridge::DefaultOrdering::NotCarried("Lower(F(name)): an expression")'
            in rendered["src/generated/shapes/mod_.rs"])
    assert "DefaultOrdering::Keys(&[]);" in rendered["src/generated/shop/shop.rs"]


def test_the_django_like_api_is_generated(rendered):
    shop = rendered["src/generated/shop/shop.rs"]
    # relation accessors are default methods of the interface: a forward one as a future, nullable
    assert ("    fn owner<S: django_orm_bridge::Store>(&self, store: &S) -> impl std::future::Future<Output = "
            "Result<Option<crate::generated::auth::user::Model>, django_orm_bridge::StoreError>> + "
            "django_orm_bridge::MaybeSend {\n        let key = self.owner_id();\n") in shop
    # reverse and many-to-many ones as querysets
    assert ("crate::generated::shop::product::Model::objects(store).filter("
            "crate::generated::shop::product::fields::SHOP_ID.exact(key))") in shop
    assert ("crate::generated::shop::category::Model::objects(store).filter(crate::generated::shop::category::fields::"
            "SHOPS.via(crate::generated::shop::shop::fields::ID.exact(key)))") in shop
    # the manager, New and Changes
    assert "    pub fn objects<S: django_orm_bridge::Store>(store: &S) -> django_orm_bridge::QuerySet<'_, Model, S> {" in shop
    assert "    pub async fn refresh_from_db<S: django_orm_bridge::Store>(&mut self, store: &S)" in shop
    new = shop.split("pub struct New {")[1].split("}")[0]
    assert "    pub location: django_orm_bridge::Geometry,\n" in new   # required: no default, not null
    assert "    pub id: Option<i64>,\n" in new and "    pub name: Option<String>,\n" in new   # automatic key, default
    changes = shop.split("pub struct Changes {")[1].split("\n}")[0]
    assert '    pub logo: Option<Option<String>>,' in changes and "    pub name: Option<String>," in changes
    # on_delete, and a constant SET_DEFAULT
    assert ".on_delete(django_orm_bridge::OnDelete::Protect)" in shop
    assert '.on_delete(django_orm_bridge::OnDelete::SetDefault(Some("\\"nobody\\"")))' in rendered["src/generated/rules/pet.rs"]
    # the registry
    assert ("    <crate::generated::shop::shop::Model as django_orm_bridge::BridgeModel>::META,\n"
            in rendered["src/lib.rs"])


def test_a_many_to_many_without_a_way_back_is_a_failed_queryset(desc):
    shop = next(m for m in desc["models"] if m["name"] == "Shop")
    shop["many_to_many"][0]["related_name"] = None
    category = next(m for m in desc["models"] if m["name"] == "Category")
    # its members follow `shops`, which is gone with the related name
    category["members"] = [m for m in category["members"] if m.get("database", "none") == "none"]
    text = render(desc).always["src/generated/shop/shop.rs"]
    assert ('django_orm_bridge::QuerySet::failed(store, django_orm_bridge::StoreError::Refused("shop.Shop.categories: '
            'the related model has no relation back through the table, so the rows cannot be asked for".into()))'
            ) in text
