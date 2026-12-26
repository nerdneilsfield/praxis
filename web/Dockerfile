FROM --platform=$BUILDPLATFORM oven/bun:1.4.3-alpine AS build
WORKDIR /build
COPY package.json bun.lock ./
RUN bun install --frozen-lockfile
COPY index.html vite.config.ts tsconfig.json ./
COPY public/ ./public/
COPY src/ ./src/
RUN VITE_PRAXIS_HOSTED=1 bun run build && \
    cp src/relay/noise/LICENSE dist/paseo-LICENSE.txt && \
    cp src/relay/noise/NOTICE dist/paseo-NOTICE.txt

FROM caddy:2.10-alpine
RUN setcap -r /usr/bin/caddy
COPY Caddyfile /etc/caddy/Caddyfile
COPY --from=build /build/dist/ /srv/
USER 65532:65532
EXPOSE 8080
CMD ["sh", "-c", ": \"${PRAXIS_RELAY_URL:?Set PRAXIS_RELAY_URL}\"; exec caddy run --config /etc/caddy/Caddyfile"]
