-- Synthetic "production" database for the demo shop. It is deliberately full of PII and
-- secrets so the subsetter and the fail closed scrubber have something real to chew on.
DROP DATABASE IF EXISTS shop_source;
CREATE DATABASE shop_source;
\c shop_source
SELECT setseed(0.42);

CREATE TABLE categories (id serial PRIMARY KEY, name text NOT NULL);
CREATE TABLE products (
  id serial PRIMARY KEY,
  category_id int NOT NULL REFERENCES categories(id),
  sku text NOT NULL UNIQUE,
  name text NOT NULL,
  price_cents int NOT NULL,
  stock int NOT NULL
);
CREATE TABLE users (
  id bigserial PRIMARY KEY,
  email text NOT NULL UNIQUE,
  full_name text NOT NULL,
  phone text,
  tax_id text,
  password_hash text NOT NULL,
  referred_by bigint REFERENCES users(id),
  created_at timestamptz NOT NULL
);
CREATE TABLE addresses (
  id bigserial PRIMARY KEY,
  user_id bigint NOT NULL REFERENCES users(id),
  line1 text NOT NULL,
  city text NOT NULL,
  zip text NOT NULL,
  is_default boolean NOT NULL DEFAULT false
);
CREATE TABLE cart_items (
  user_id bigint NOT NULL REFERENCES users(id),
  product_id int NOT NULL REFERENCES products(id),
  qty int NOT NULL,
  PRIMARY KEY (user_id, product_id)
);
CREATE TABLE orders (
  id bigserial PRIMARY KEY,
  user_id bigint NOT NULL REFERENCES users(id),
  shipping_address_id bigint REFERENCES addresses(id),
  status text NOT NULL,
  total_cents int NOT NULL,
  confirmation text NOT NULL,
  created_at timestamptz NOT NULL
);
CREATE TABLE order_items (
  id bigserial PRIMARY KEY,
  order_id bigint NOT NULL REFERENCES orders(id),
  product_id int NOT NULL REFERENCES products(id),
  qty int NOT NULL,
  unit_price_cents int NOT NULL
);
CREATE TABLE payments (
  id bigserial PRIMARY KEY,
  order_id bigint NOT NULL REFERENCES orders(id),
  card_brand text NOT NULL,
  card_number text NOT NULL,
  card_last4 text NOT NULL,
  amount_cents int NOT NULL,
  processor_ref text NOT NULL,
  created_at timestamptz NOT NULL
);
CREATE TABLE api_keys (
  id bigserial PRIMARY KEY,
  user_id bigint NOT NULL REFERENCES users(id),
  token text NOT NULL,
  created_at timestamptz NOT NULL
);
CREATE TABLE support_tickets (
  id bigserial PRIMARY KEY,
  user_id bigint NOT NULL REFERENCES users(id),
  body text NOT NULL
);
CREATE TABLE audit_log (id bigserial PRIMARY KEY, actor text NOT NULL, detail jsonb NOT NULL);
CREATE TABLE feature_flags (name text PRIMARY KEY, enabled boolean NOT NULL);

INSERT INTO categories (name) SELECT 'category ' || g FROM generate_series(1, 40) g;
INSERT INTO products (category_id, sku, name, price_cents, stock)
SELECT 1 + (g % 40), 'SKU-' || lpad(g::text, 6, '0'), 'Product ' || g, 199 + (random() * 20000)::int, (random() * 500)::int
FROM generate_series(1, 5000) g;

INSERT INTO users (email, full_name, phone, tax_id, password_hash, created_at)
SELECT 'person' || g || '@gmail.com',
       (ARRAY['Ana','Ben','Chen','Dara','Eli','Fatima','Gus','Hana'])[1 + g % 8] || ' ' ||
       (ARRAY['Lopez','Smith','Wang','Okafor','Kim','Haddad','Rossi','Novak'])[1 + (g / 8) % 8],
       '(' || lpad((200 + g % 700)::text, 3, '0') || ') 555-' || lpad((g % 10000)::text, 4, '0'),
       lpad((g % 900)::text, 3, '0') || '-' || lpad((g % 90)::text, 2, '0') || '-' || lpad((g % 9000)::text, 4, '0'),
       '$2b$12$' || md5(g::text) || md5((g * 7)::text),
       timestamptz '2022-01-01' + (g || ' minutes')::interval
FROM generate_series(1, 250000) g;
UPDATE users SET referred_by = 1 + ((id * 7919) % (id - 1)) WHERE id > 1 AND id % 5 = 0;

INSERT INTO addresses (user_id, line1, city, zip, is_default)
SELECT u, (100 + u % 9000) || ' Main St', (ARRAY['Tempe','Austin','Denver','Boston'])[1 + u % 4], lpad((u % 99999)::text, 5, '0'), k = 1
FROM generate_series(1, 250000) u, generate_series(1, 1 + (u % 2)) k;

INSERT INTO orders (user_id, shipping_address_id, status, total_cents, confirmation, created_at)
SELECT u, NULL, (ARRAY['paid','shipped','delivered'])[1 + (u + k) % 3], 0,
       upper(substr(md5(u::text || k::text), 1, 10)), timestamptz '2023-01-01' + ((u * 4 + k) || ' minutes')::interval
FROM generate_series(1, 250000) u, generate_series(1, 1 + (u % 7)) k;
UPDATE orders o SET shipping_address_id = a.id FROM addresses a WHERE a.user_id = o.user_id AND a.is_default;

INSERT INTO order_items (order_id, product_id, qty, unit_price_cents)
SELECT o.id, p.id, 1 + (o.id + k) % 3, p.price_cents
FROM orders o, generate_series(1, 1 + (o.id % 4)) k
JOIN LATERAL (SELECT id, price_cents FROM products WHERE id = 1 + ((o.id * 31 + k * 977) % 5000)) p ON true;
UPDATE orders o SET total_cents = s.t FROM (SELECT order_id, sum(qty * unit_price_cents) t FROM order_items GROUP BY 1) s WHERE s.order_id = o.id;

INSERT INTO payments (order_id, card_brand, card_number, card_last4, amount_cents, processor_ref, created_at)
SELECT id, 'visa', '4111111111111111', '1111', total_cents, 'ch_' || md5(id::text), created_at FROM orders;

INSERT INTO cart_items (user_id, product_id, qty)
SELECT u, 1 + ((u * 13 + k * 101) % 5000), 1 + k % 2 FROM generate_series(1, 250000, 3) u, generate_series(1, 3) k;

INSERT INTO api_keys (user_id, token, created_at)
SELECT u, 'sk_live_' || md5(u::text) || substr(md5((u + 1)::text), 1, 8), now() FROM generate_series(1, 250000, 10) u;

INSERT INTO support_tickets (user_id, body)
SELECT u, CASE u % 4
  WHEN 0 THEN 'Please charge my other card 4242 4242 4242 4242 instead.'
  WHEN 1 THEN 'You can reach me at backup' || u || '@yahoo.com or (480) 555-0' || lpad((u % 1000)::text, 3, '0')
  WHEN 2 THEN 'My AWS key AKIAIOSFODNN7EXAMPLE leaked in a screenshot, sorry.'
  ELSE 'Package arrived damaged, box was crushed.' END
FROM generate_series(1, 250000, 25) u;

INSERT INTO audit_log (actor, detail) SELECT 'admin@corp.com', jsonb_build_object('op', 'login', 'ip', '10.0.0.' || g % 255) FROM generate_series(1, 20000) g;
INSERT INTO feature_flags VALUES ('new_checkout', false), ('dark_mode', true);

CREATE INDEX ON orders (user_id);
CREATE INDEX ON order_items (order_id);
CREATE INDEX ON payments (order_id);
CREATE INDEX ON addresses (user_id);
ANALYZE;
SELECT relname, n_live_tup FROM pg_stat_user_tables ORDER BY relname;
