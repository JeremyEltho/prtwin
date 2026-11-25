"""Relational subsetting and fail closed scrubbing.

Pipeline: schema.copy_schema -> subset.run (FK graph traversal on the source, streamed COPY into
the target) -> scrub.apply (deterministic HMAC pseudonymization) -> scrub.verify (detector sweep over
every text column; any hit aborts the snapshot).
"""
