from .context import iso, now, rand
from .db import tx

ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789"


def confirmation_code() -> str:
    return "".join(ALPHABET[int(rand() * len(ALPHABET))] for _ in range(10))


# Refactor: read the cart, then resolve each line's price through the catalog so pricing logic
# lives in one place (price_for), and write each line item on its own.
def price_for(db, product_id: int) -> int:
    return db.execute("SELECT price_cents FROM products WHERE id = %s", (product_id,)).fetchone()[0]


def checkout(user_id: int):
    """Turn a user's cart into a paid order."""
    with tx() as db:
        cart = db.execute(
            "SELECT product_id, qty FROM cart_items WHERE user_id = %s ORDER BY product_id FOR UPDATE", (user_id,)
        ).fetchall()
        if not cart:
            return 409, {"error": "cart is empty"}
        items = [(pid, qty, price_for(db, pid)) for pid, qty in cart]
        created_at = now()
        addr = db.execute(
            "SELECT id FROM addresses WHERE user_id = %s ORDER BY is_default DESC, id LIMIT 1", (user_id,)
        ).fetchone()
        confirmation = confirmation_code()
        (order_id,) = db.execute(
            """INSERT INTO orders (user_id, shipping_address_id, status, total_cents, confirmation, created_at)
               VALUES (%s, %s, 'paid', 0, %s, %s) RETURNING id""",
            (user_id, addr[0] if addr else None, confirmation, created_at),
        ).fetchone()
        for pid, qty, price in items:
            db.execute(
                "INSERT INTO order_items (order_id, product_id, qty, unit_price_cents) VALUES (%s, %s, %s, %s)",
                (order_id, pid, qty, price),
            )
        (total,) = db.execute(
            "SELECT coalesce(sum(qty * unit_price_cents), 0)::int FROM order_items WHERE order_id = %s", (order_id,)
        ).fetchone()
        db.execute("UPDATE orders SET total_cents = %s WHERE id = %s", (total, order_id))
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
