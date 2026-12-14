"""What Django's collector does on each `on_delete` shape of the `rules` example app.

`tests/e2e/deletes.rs` makes the same rows and runs the same deletes through the generated
`delete_cascade`, and expects exactly these outcomes: the refusals, the rows deleted in total and
the rows left. These tests are the evidence that those expectations are Django's own.
"""

import pytest
from django.db.models import ProtectedError, RestrictedError

from tests.example.rules.models import (
    Album,
    Artist,
    City,
    Country,
    Holder,
    Keeper,
    Node,
    Passport,
    Person,
    Pet,
    Region,
    Song,
    X,
)


def test_a_cascade_cycle_deletes_each_row_once():
    a = Node.objects.create(name="a")
    b = Node.objects.create(name="b", parent=a)
    a.parent = b
    a.save()
    Node.objects.create(name="c", parent=a)
    d = Node.objects.create(name="d")
    assert a.delete()[0] == 3
    assert list(Node.objects.values_list("pk", flat=True)) == [d.pk]


def test_restrict_allows_rows_the_same_delete_removes():
    artist = Artist.objects.create(name="artist")
    album = Album.objects.create(artist=artist)
    Song.objects.create(artist=artist, album=album)
    assert artist.delete()[0] == 3
    assert not Album.objects.exists() and not Song.objects.exists()


def test_restrict_refuses_rows_that_stay():
    artist = Artist.objects.create(name="artist")
    album = Album.objects.create(artist=artist)
    song = Song.objects.create(artist=artist, album=album)
    with pytest.raises(RestrictedError):
        album.delete()
    assert Album.objects.filter(pk=album.pk).exists() and Song.objects.filter(pk=song.pk).exists()


def test_set_default():
    Keeper.objects.create(slug="nobody")
    kim = Keeper.objects.create(slug="kim")
    pet = Pet.objects.create(keeper=kim)
    assert kim.delete()[0] == 1
    pet.refresh_from_db()
    assert pet.keeper_id == "nobody"


def test_one_to_one_cascade():
    person = Person.objects.create(name="p")
    Passport.objects.create(person=person)
    assert person.delete()[0] == 2
    assert not Passport.objects.exists()


def test_three_levels():
    country = Country.objects.create(name="c")
    other = Country.objects.create(name="o")
    first, second = Region.objects.create(country=country), Region.objects.create(country=country)
    kept = Region.objects.create(country=other)
    for region in (first, first, second, kept):
        City.objects.create(region=region)
    assert country.delete()[0] == 6   # country + 2 regions + 3 cities
    assert list(Region.objects.values_list("pk", flat=True)) == [kept.pk]
    assert list(City.objects.values_list("region_id", flat=True)) == [kept.pk]


def test_protect_is_not_excused_by_a_cascade_of_the_same_row():
    holder = Holder.objects.create(name="h")
    x = X.objects.create(a=holder, b=holder)
    with pytest.raises(ProtectedError):
        holder.delete()
    assert Holder.objects.filter(pk=holder.pk).exists() and X.objects.filter(pk=x.pk).exists()


def test_cascade_through_a_while_b_points_elsewhere():
    holder, other = Holder.objects.create(name="h"), Holder.objects.create(name="o")
    X.objects.create(a=holder, b=other)
    assert holder.delete()[0] == 2
    assert not X.objects.exists() and Holder.objects.filter(pk=other.pk).exists()


def test_a_missing_row_deletes_nothing():
    assert Holder.objects.filter(pk=999_999_999).delete()[0] == 0
