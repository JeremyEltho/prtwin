from prtwin.subset.detect import luhn, redact, scan


def kinds(s):
    return [h.kind for h in scan(s)]


def test_finds_planted_secrets():
    assert kinds("charge 4242 4242 4242 4242 please") == ["card"]
    assert kinds("4111111111111111") == ["card"]
    assert kinds("mail backup9@yahoo.com") == ["email"]
    assert kinds("call (480) 555-0123 now") == ["phone"]
    assert kinds("ssn 123-45-6789") == ["ssn"]
    assert kinds("key AKIAIOSFODNN7EXAMPLE leaked") == ["aws_key"]
    assert kinds("sk_live_abcdef0123456789") == ["stripe_key"]


def test_ignores_synthetic_and_non_luhn():
    assert scan("user_abcdef@example.test") == []
    assert scan("(555) 555-0142") == []
    assert not luhn("1234567890123")
    assert scan("SKU-000123 Product 9") == []


def test_redacts_in_place():
    assert redact("card 4242 4242 4242 4242, mail a@b.co") == "card [REDACTED:card], mail [REDACTED:email]"
