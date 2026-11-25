from __future__ import annotations

import logging
from pathlib import Path

import psycopg

from . import schema, scrub, subset
from .config import Config
from .graph import Graph

log = logging.getLogger("prtwin.pipeline")


def connect(url: str) -> psycopg.Connection:
    return psycopg.connect(url, autocommit=True)


def build(config: str | Path, source_url: str, target_url: str, schema_too: bool = True) -> dict:
    """Full sanitized slice build: schema, subset, scrub, verify. Any failure means no snapshot."""
    cfg = Config.load(config)
    scrubber = scrub.Scrubber.from_env(cfg.scrub)
    with connect(source_url) as src:
        g = Graph.load(src)
        scrub.classify(g, cfg.scrub)  # classify before moving a single byte
        if schema_too:
            schema.copy_schema(source_url, target_url)
        with connect(target_url) as dst:
            subset_report = subset.run(cfg.subset, src, dst)
            scrub_report = scrub.apply(g, cfg.scrub, scrubber, dst)
            verify_report = scrub.verify(g, dst)
            if verify_report.total_findings:
                log.error("verification failed: %s", verify_report.to_dict())
                raise RuntimeError(
                    f"verification found {verify_report.total_findings} sensitive values after scrubbing; snapshot rejected"
                )
            dst.execute("VACUUM ANALYZE")
    v = verify_report.to_dict()
    v.pop("findings")
    return {"subset": subset_report, "scrub": scrub_report, "verify": v}
