from .context import iso, now, rand
from .db import tx

ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789"


def confirmation_code() -> str:
    return "".join(ALPHABET[int(rand() * len(ALPHABET))] for _ in range(10))


def checkout(user_id: int):
    """Turn a user's cart into a paid order."""
    with tx() as db:
        items = db.execute(
            """SELECT c.product_id, c.qty, p.price_cents
                 FROM cart_items c JOIN products p ON p.id = c.product_id
                WHERE c.user_id = %s
                ORDER BY c.product_id
                  FOR UPDATE OF c""",
            (user_id,),
        ).fetchall()
        if not items:
            return 409, {"error": "cart is empty"}
        total = sum(qty * price for _, qty, price in items)
        created_at = now()
        addr = db.execute(
            "SELECT id FROM addresses WHERE user_id = %s ORDER BY is_default DESC, id LIMIT 1", (user_id,)
        ).fetchone()
        confirmation = confirmation_code()
        (order_id,) = db.execute(
            """INSERT INTO orders (user_id, shipping_address_id, status, total_cents, confirmation, created_at)
               VALUES (%s, %s, 'paid', %s, %s, %s) RETURNING id""",
            (user_id, addr[0] if addr else None, total, confirmation, created_at),
        ).fetchone()
        db.execute(
            """INSERT INTO order_items (order_id, product_id, qty, unit_price_cents)
               SELECT %s, x.product_id, x.qty, x.price
                 FROM unnest(%s::int[], %s::int[], %s::int[]) AS x(product_id, qty, price)""",
            (order_id, [i[0] for i in items], [i[1] for i in items], [i[2] for i in items]),
        )
        db.execute(
            """INSERT INTO payments (order_id, card_brand, card_number, card_last4, amount_cents, processor_ref, created_at)
               VALUES (%s, 'visa', 'tok_demo', '4242', %s, %s, %s)""",
            (order_id, total, "ch_" + confirmation_code().lower(), created_at),
        )
        db.execute("DELETE FROM cart_items WHERE user_id = %s", (user_id,))
    return 201, {
        "order_id": order_id,
        "confirmation": confirmation,
        "total_cents": total,
        "created_at": iso(created_at),
        "items": [{"product_id": p, "qty": q, "unit_price_cents": c} for p, q, c in items],
    }
