# FenPOS Agent (Rust)

The Rust rewrite of the FenPOS printer agent. It builds to the image `ghcr.io/natroutter/fenpos-agent:rust-dev`.

## Build

```sh
docker buildx bake agent-rs
```

## Push

```sh
docker login ghcr.io
docker buildx bake agent-rs --push
```

## Copy to a device without a registry

```sh
docker buildx bake agent-rs --set agent-rs.platform=linux/arm64 --set agent-rs.output=type=docker,dest=fenpos-agent-rust-dev.tar
```

Then on the device:

```sh
docker load -i fenpos-agent-rust-dev.tar
```

## Run

**Back up `data/` first.** The first start renames `agent.db`, so the Java agent can no longer read it afterwards.

```sh
docker run -it --name fenpos-agent-rust \
  --device /dev/ttyUSB0 --group-add 20 \
  -e FENPOS_SERVER=... -e FENPOS_PAIR_CODE=... -e TZ=Europe/Helsinki \
  -v "$PWD/data:/app/data" -v "$PWD/logs:/app/logs" \
  ghcr.io/natroutter/fenpos-agent:rust-dev
```
