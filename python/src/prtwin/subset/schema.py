"""Copy the schema (no data) from source to target with pg_dump | psql."""
import subprocess


def copy_schema(source_url: str, target_url: str) -> None:
    dump = subprocess.run(
        ["pg_dump", "--schema-only", "--no-owner", "--no-privileges", "--dbname", source_url],
        capture_output=True,
    )
    if dump.returncode:
        raise RuntimeError(f"pg_dump failed: {dump.stderr.decode().strip()}")
    applied = subprocess.run(
        ["psql", "-q", "-v", "ON_ERROR_STOP=1", "--dbname", target_url],
        input=dump.stdout,
        capture_output=True,
    )
    if applied.returncode:
        raise RuntimeError(f"applying schema failed: {applied.stderr.decode().strip()}")
