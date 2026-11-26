#!/usr/bin/env bash
# Builds a local git repo for the demo shop that stands in for acme/shop on GitHub:
#   main      the shop as it ships today
#   pr-42     "refactor checkout pricing" which looks harmless and quietly adds N+1 queries
#   pr-43     "totals as dollars" which silently breaks the order history response contract
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
REPO="$ROOT/.state/repos/shop"
rm -rf "$REPO"
mkdir -p "$REPO"
cd "$REPO"
git init -q -b main
git config user.name "Shop Dev"
git config user.email "dev@shop.example"
cp -r "$ROOT/demo/shop/shop" "$ROOT/demo/shop/requirements.txt" "$ROOT/demo/shop/Dockerfile" "$ROOT/demo/shop/.gitignore" .
git add -A
git commit -qm "shop: catalog, carts, checkout"
git checkout -q -b pr-42
cp "$ROOT/demo/pr-42/shop/checkout.py" shop/checkout.py
git commit -qam "checkout: resolve line prices through price_for() and write items individually"
git checkout -q main
git checkout -q -b pr-43
cp "$ROOT/demo/pr-43/shop/server.py" shop/server.py
git commit -qam "orders: return totals as dollar strings for the new history page"
git checkout -q main
echo "main  $(git rev-parse main)"
echo "pr-42 $(git rev-parse pr-42)"
echo "pr-43 $(git rev-parse pr-43)"
