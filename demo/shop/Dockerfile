# Dependencies are vendored by the PRTwin builder (pip install --target vendor) before `docker build`,
# so this build needs no network.
FROM python:3.13-slim
WORKDIR /app
COPY vendor /app/vendor
COPY shop /app/shop
ENV PYTHONPATH=/app/vendor PYTHONUNBUFFERED=1 PORT=3000
EXPOSE 3000
CMD ["python", "-m", "shop.server"]
