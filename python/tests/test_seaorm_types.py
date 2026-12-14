import re

import pytest
from django.core.management import CommandError, call_command
from django.db import models

from django_orm_bridge.export import describe
from django_orm_bridge.targets import TargetError, get_target
from django_orm_bridge.targets.seaorm.types import UnmappedField
from tests.helpers import field


class MyDuration(models.DurationField):
    """A project field class: mapped through the MRO when its base is mapped."""


@pytest.fixture
def desc():
    return describe()


@pytest.fixture
def t():
    return get_target("seaorm")


def test_types(desc, t):
    assert t.rust_type(field(desc, "shop.Shop", "logo_url")) == "Option<String>"
    assert t.rust_type(field(desc, "shop.Shop", "location")) == "django_orm_bridge::Geometry"
    assert 'select_as = "bytea"' in " ".join(t.column_attrs(field(desc, "shop.Shop", "location")))
    assert t.rust_type(field(desc, "shop.Product", "shop_id")) == "i64"
    assert t.rust_type(field(desc, "shop.Shop", "last_ip")) == "Option<IpNetwork>"
    assert 'column_name = "logoUrl"' in t.column_attrs(field(desc, "shop.Shop", "logo_url"))


def test_unmapped_class_stops(settings):
    with pytest.raises(UnmappedField, match=r"no seaorm type for django.db.models.DurationField; add it to ORM_BRIDGE\['TYPES'\]\['seaorm'\]"):
        get_target("seaorm").rust_type({"class": "django.db.models.DurationField", "null": False, "model": "x.Y", "name": "d"})


def test_project_type_entries_win(settings):
    settings.ORM_BRIDGE = {"TYPES": {"seaorm": {"django.db.models.DurationField": {"rust": "i64", "attrs": [], "sample": "1"}}}}
    assert get_target("seaorm").rust_type({"class": "django.db.models.DurationField", "null": False}) == "i64"


def test_unknown_target(tmp_path):
    # library code raises TargetError; the command turns it into a CommandError with the same text
    with pytest.raises(TargetError, match=r"^unknown target 'x'; available: seaorm$"):
        get_target("x")
    with pytest.raises(CommandError, match=r"^unknown target 'x'; available: seaorm$"):
        call_command("orm_bridge", "generate", "--target", "x", "--out", str(tmp_path))


def test_unmapped_message_names_the_field(t):
    f = {"class": "django.db.models.JSONField", "null": False, "model": "shop.Shop", "name": "meta"}
    error = UnmappedField(f["model"], f["name"], f["class"])
    assert str(error) == ("shop.Shop.meta: no seaorm type for django.db.models.JSONField; "
                          "add it to ORM_BRIDGE['TYPES']['seaorm']")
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
        "BooleanField": "bool", "FloatField": "f64", "DecimalField": "Decimal",
        "DateTimeField": "DateTimeWithTimeZone", "DateField": "Date", "TimeField": "Time",
        "UUIDField": "Uuid", "JSONField": "Json", "BinaryField": "Vec<u8>",
        "GenericIPAddressField": "IpNetwork",
    }
    for name, rust_type in expected.items():
        assert rust(f"django.db.models.{name}") == rust_type, name
    for name in ("GeometryField", "PointField", "PolygonField", "MultiPolygonField"):
        assert rust(f"django.contrib.gis.db.models.{name}", db_type="geometry(POINT,4326)") == \
            "django_orm_bridge::Geometry"
    assert t.rust_type(field(desc, "shop.Shop", "meta")) == "Json"


def test_relations_take_the_type_of_the_column_they_point_to(desc, t):
    assert t.rust_type(field(desc, "shop.Category", "parent_id")) == "Option<String>"   # CharField pk
    assert t.rust_type(field(desc, "shop.Shop", "owner_id")) == "Option<i32>"          # one-to-one, auth AutoField
    assert t.rust_type(field(desc, "shop.Tagged", "content_type_id")) == "i32"


def test_unmapped_relation_target_names_the_target_class(t):
    f = {"class": "django.db.models.ForeignKey", "target_class": "django.db.models.DurationField",
         "null": False, "model": "x.Y", "name": "other_id"}
    with pytest.raises(UnmappedField, match=r"^x\.Y\.other_id: no seaorm type for django.db.models.DurationField;"):
        t.rust_type(f)


def test_project_entries_follow_the_mro(settings, t):
    settings.ORM_BRIDGE = {"TYPES": {"seaorm": {
        "django.db.models.DurationField": {"rust": "i64", "attrs": ['column_type = "BigInteger"'], "sample": "7"},
    }}}
    f = {"class": f"{__name__}.MyDuration", "null": True, "model": "x.Y", "name": "d", "column": "d", "pk": False}
    assert t.rust_type(f) == "Option<i64>"
    assert t.column_attrs(f) == ['column_type = "BigInteger"']
    assert t.sample(f, 3) == "Some(7)"


def test_project_entries_win_over_built_in_ones(settings, t):
    settings.ORM_BRIDGE = {"TYPES": {"seaorm": {
        "django.db.models.CharField": {"rust": "MyText", "attrs": [], "sample": "MyText::default()"},
    }}}
    # URLField's own class has no entry; its base CharField has a project one
    assert t.rust_type({"class": "django.db.models.URLField", "null": False}) == "MyText"


def test_incomplete_project_entry_stops(settings, t):
    settings.ORM_BRIDGE = {"TYPES": {"seaorm": {"django.db.models.DurationField": {"rust": "i64"}}}}
    with pytest.raises(TargetError, match=r"ORM_BRIDGE\['TYPES'\]\['seaorm'\]\['django.db.models.DurationField'\] "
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
    settings.ORM_BRIDGE = {"TYPES": {"seaorm": {"nowhere.Key": {"rust": "i64", "attrs": [], "sample": "1"}}}}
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
        with pytest.raises(TargetError, match=rf"^shop\.Shop\.{name}: no seaorm name for '{name}'; rename the field"):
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
        'DateTimeWithTimeZone::parse_from_rfc3339("2000-01-04T00:00:00+00:00").unwrap()'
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
