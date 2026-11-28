"""Synthetic "production" traffic for the demo shop: a seeded mix of browsing, carts and checkouts.

Usage: python scripts/loadgen.py <base-url> <requests> [seed]
Sequential on purpose: the recording should have a single, well defined order of writes.
"""
import json
import random
import sys
import time

import httpx


def main() -> None:
    base, n = sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 12500
    rng = random.Random(int(sys.argv[3]) if len(sys.argv) > 3 else 7)
    c = httpx.Client(base_url=base, trust_env=False, timeout=10)
    users = c.get("/api/users/sample", params={"n": 2000}).json()
    order_ids: list[int] = []
    carted: list[int] = []
    counts: dict[str, int] = {}
    t0 = time.monotonic()
    i = 1  # the users/sample call above is request #1
    while i < n:
        r, u = rng.random(), rng.choice(users)
        if r < 0.28:
            key = "products"
            c.get("/api/products", params={"category": rng.randint(1, 40), "limit": 20})
        elif r < 0.42:
            key = "product"
            c.get(f"/api/products/{rng.randint(1, 5000)}")
        elif r < 0.60:
            key = "user_orders"
            order_ids += [o["id"] for o in c.get(f"/api/users/{u}/orders", params={"limit": 10}).json()[:3]]
            del order_ids[:-5000]
        elif r < 0.74:
            key = "order"
            c.get(f"/api/orders/{rng.choice(order_ids) if order_ids else 1}")
        elif r < 0.86:
            key = "cart_add"
            for k in range(rng.randint(2, 5)):
                if i >= n:
                    break
                if k:
                    i += 1
                c.post(f"/api/cart/{u}/items", json={"product_id": rng.randint(1, 5000), "qty": rng.randint(1, 3)})
            if u not in carted:
                carted.append(u)
        elif r < 0.95:
            key = "checkout"
            who = carted.pop(rng.randrange(len(carted))) if carted and rng.random() < 0.85 else u
            resp = c.post("/api/checkout", json={"user_id": who})
            if resp.status_code == 201:
                order_ids.append(resp.json()["order_id"])
        else:
            key = "cart"
            c.get(f"/api/cart/{u}")
        counts[key] = counts.get(key, 0) + 1
        i += 1
        if i % 2500 == 0:
            print(f"  {i}/{n}  {time.monotonic() - t0:.1f}s", file=sys.stderr)
    print(json.dumps({"requests": n, "seconds": round(time.monotonic() - t0, 2), "mix": counts}))


if __name__ == "__main__":
    main()
