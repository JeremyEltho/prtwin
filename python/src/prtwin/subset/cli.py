"""prtwin-subset: build a sanitized slice of a production database, or audit one."""
from __future__ import annotations

import argparse
import json
import logging
import os
import sys

from . import pipeline, scrub
from .graph import Graph


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(prog="prtwin-subset", description=__doc__)
    p.add_argument("--source", default=os.environ.get("PRTWIN_SOURCE_URL"))
    p.add_argument("--target", default=os.environ.get("PRTWIN_TARGET_URL"), required="PRTWIN_TARGET_URL" not in os.environ)
    p.add_argument("--config", default="config/subset.toml")
    p.add_argument("--no-schema", action="store_true", help="target already has the schema")
    p.add_argument("--verify-only", action="store_true", help="only sweep --target with the detectors; exit 1 on any finding")
    a = p.parse_args(argv)
    # Logs go to stderr so stdout is a clean JSON report the control plane can parse.
    logging.basicConfig(level=logging.INFO, stream=sys.stderr, format="%(asctime)s %(levelname)s %(name)s: %(message)s")
    try:
        if a.verify_only:
            with pipeline.connect(a.target) as db:
                rep = scrub.verify(Graph.load(db), db)
            print(json.dumps(rep.to_dict(), indent=2))
            return 1 if rep.total_findings else 0
        if not a.source:
            p.error("--source is required")
        print(json.dumps(pipeline.build(a.config, a.source, a.target, not a.no_schema), indent=2))
        return 0
    except Exception as e:  # noqa: BLE001 - the CLI's job is to turn any failure into a nonzero exit
        logging.getLogger("prtwin").error("%s", e)
        return 1


if __name__ == "__main__":
    sys.exit(main())
