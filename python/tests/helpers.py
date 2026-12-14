"""Lookups into a description and into the models, shared by the tests."""

from django_orm_bridge import members_of


def model(desc, label):
    app, name = label.split(".")
    return next(m for m in desc["models"] if (m["app"], m["name"]) == (app, name))


def field(desc, label, name):
    return next(f for f in model(desc, label)["fields"] if f["name"] == name)


def relation(desc, label, name):
    return next(r for r in model(desc, label)["relations"] if r["name"] == name)


def member_desc(desc, label, name):
    return next(m for m in model(desc, label)["members"] if m["name"] == name)


def member(model_class, name):
    """The bridge `Member` called `name` of a Django model class."""
    return next(m for m in members_of(model_class) if m.name == name)
