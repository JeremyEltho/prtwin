import pytest

from prtwin.subset.config import ScrubConfig, Strategy
from prtwin.subset.detect import scan
from prtwin.subset.graph import Column, Graph, Table
from prtwin.subset.scrub import Scrubber, classify, looks_sensitive

S = Scrubber(b"0123456789abcdef0123")


def test_deterministic_and_letters_only():
    e = Strategy("email")
    a = S.transform("users.email", e, "person1@gmail.com")
    assert a == S.transform("users.email", e, "person1@gmail.com")
    assert a != S.transform("users.email", e, "person2@gmail.com")
    assert scan(a) == []
    assert scan(S.transform("payments.card_number", Strategy("card"), "4111111111111111")) == []
    assert scan(S.transform("users.phone", Strategy("phone"), "(480) 555-1234")) == []
    assert S.transform("users.tax_id", Strategy("null"), "123-45-6789") is None


def test_sensitive_names():
    assert looks_sensitive("email") and looks_sensitive("card_number")
    assert not looks_sensitive("status")


def graph(*cols):
    return Graph(tables={"users": Table("users", ["id"], [Column(c, "text", True) for c in cols])})


def test_classification_fails_closed():
    with pytest.raises(ValueError, match="unclassified columns: \\['users.phone'\\]"):
        classify(graph("email", "phone"), ScrubConfig({"users.email": Strategy("email")}))
    with pytest.raises(ValueError, match="users.email"):
        classify(graph("email"), ScrubConfig({"users.email": Strategy("keep")}))
    plan = classify(graph("email"), ScrubConfig({"users.email": Strategy("keep_reviewed")}))
    assert plan[("users", "email")].name == "keep_reviewed"
