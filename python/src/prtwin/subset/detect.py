"""PII and secret detectors used both to redact free text and to verify a finished slice."""
from __future__ import annotations

import re
from dataclasses import dataclass

# Priority order: earlier detectors win overlapping spans.
DETECTORS: list[tuple[str, re.Pattern[str]]] = [
    ("private_key", re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----")),
    ("jwt", re.compile(r"\beyJ[\w-]+\.eyJ[\w-]+\.[\w-]+")),
    ("aws_key", re.compile(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b")),
    ("stripe_key", re.compile(r"\b[sr]k_(?:live|test)_[0-9A-Za-z]{10,}\b")),
    ("github_token", re.compile(r"\bgh[pousr]_[0-9A-Za-z]{30,}\b")),
    ("email", re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}")),
    ("ssn", re.compile(r"\b\d{3}-\d{2}-\d{4}\b")),
    ("card", re.compile(r"\b\d(?:[ -]?\d){12,18}\b")),
    ("phone", re.compile(r"(?:\(\d{3}\)\s?|\b\d{3}[-. ])\d{3}[-. ]\d{4}\b")),
]


@dataclass(frozen=True)
class Hit:
    kind: str
    start: int
    end: int


def _digits(s: str) -> str:
    return "".join(c for c in s if c.isdigit())


def luhn(digits: str) -> bool:
    total = 0
    for i, c in enumerate(reversed(digits)):
        v = int(c)
        if i % 2 == 1:
            v *= 2
            if v > 9:
                v -= 9
        total += v
    return total % 10 == 0


def _synthetic(kind: str, m: str) -> bool:
    """Values our own scrubber emits must not trip the verifier."""
    if kind == "email":
        return m.lower().endswith("@example.test")
    if kind == "phone":
        # Only the exact shape the scrubber emits: (555) 555-01NN, a NANP fictional number.
        d = _digits(m)
        return len(d) == 10 and d.startswith("55555501")
    return False


def scan(text: str) -> list[Hit]:
    hits: list[Hit] = []
    for kind, rx in DETECTORS:
        for m in rx.finditer(text):
            if _synthetic(kind, m.group()):
                continue
            if kind == "card" and not luhn(_digits(m.group())):
                continue
            if any(m.start() < h.end and h.start < m.end() for h in hits):
                continue
            hits.append(Hit(kind, m.start(), m.end()))
    return sorted(hits, key=lambda h: h.start)


def redact(text: str) -> str:
    hits = scan(text)
    if not hits:
        return text
    out, at = [], 0
    for h in hits:
        out.append(text[at:h.start])
        out.append(f"[REDACTED:{h.kind}]")
        at = h.end
    out.append(text[at:])
    return "".join(out)


def mask(value: str) -> str:
    """Mask a value for logs so a failure report never re-leaks what it found."""
    if len(value) <= 4:
        return "****"
    return value[:2] + "*" * min(len(value) - 2, 12)
