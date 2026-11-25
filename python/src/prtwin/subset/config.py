from __future__ import annotations

import tomllib
from dataclasses import dataclass, field
from pathlib import Path

NAMED = {
    "keep",          # reviewed as safe; rejected on columns whose name looks sensitive
    "keep_reviewed", # sensitive looking name, reviewed and actually safe
    "null",
    "email",
    "name",
    "phone",
    "street",
    "zip",
    "hash",
    "secret",
    "card",
    "free_text",     # every detector match is replaced in place
}


@dataclass(frozen=True)
class Strategy:
    name: str
    const: str | None = None

    @staticmethod
    def parse(raw: object, where: str) -> "Strategy":
        if isinstance(raw, str):
            if raw not in NAMED:
                raise ValueError(f"{where}: unknown strategy {raw!r}")
            return Strategy(raw)
        if isinstance(raw, dict) and set(raw) == {"const"}:
            return Strategy("const", str(raw["const"]))
        raise ValueError(f"{where}: strategy must be a name or {{ const = \"...\" }}")


@dataclass
class Invariant:
    name: str
    sql: str


@dataclass
class SubsetConfig:
    root_table: str
    root_count: int
    seed: str = "prtwin"
    full_copy: list[str] = field(default_factory=list)  # lookup tables copied whole, never propagate downward
    skip: list[str] = field(default_factory=list)       # tables deliberately left empty
    invariants: list[Invariant] = field(default_factory=list)


@dataclass
class ScrubConfig:
    columns: dict[str, Strategy]
    key_env: str = "PRTWIN_SCRUB_KEY"


@dataclass
class Config:
    subset: SubsetConfig
    scrub: ScrubConfig

    @staticmethod
    def load(path: str | Path) -> "Config":
        raw = tomllib.loads(Path(path).read_text())
        s = raw["subset"]
        subset = SubsetConfig(
            root_table=s["root_table"],
            root_count=int(s["root_count"]),
            seed=s.get("seed", "prtwin"),
            full_copy=list(s.get("full_copy", [])),
            skip=list(s.get("skip", [])),
            invariants=[Invariant(i["name"], i["sql"]) for i in s.get("invariants", [])],
        )
        sc = raw["scrub"]
        cols = {k: Strategy.parse(v, k) for k, v in sc["columns"].items()}
        return Config(subset, ScrubConfig(cols, sc.get("key_env", "PRTWIN_SCRUB_KEY")))
