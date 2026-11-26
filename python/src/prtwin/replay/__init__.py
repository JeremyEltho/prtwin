"""Deterministic replay of recorded production traffic against two environments.

Recording: an OTel instrumented service exports server spans over OTLP; prtwin-ingest turns each
into a RecordedRequest and appends it to a Redis Stream.
Replay: requests are sent in recorded order to a base env and a PR env built from identical copy on
write clones, each request carrying its recorded timestamp as a frozen clock and its trace id as an
RNG seed. Same data, same order, same clock, same randomness: any difference in a response is the
code's doing. Requests are paired (base and head back to back, order flipped per request) so host
noise lands on both sides of the latency comparison.
"""
