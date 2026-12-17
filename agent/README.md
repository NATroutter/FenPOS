# FenPOS Agent

The FenPOS printer agent, written in Rust. It builds to the image `ghcr.io/natroutter/fenpos-agent`.

## Build

```sh
docker buildx bake agent
```

## Copy to a device without a registry

```sh
docker buildx bake agent --set agent.platform=linux/arm64 --set agent.output=type=docker,dest=fenpos-agent.tar
```

Then on the device:

```sh
docker load -i fenpos-agent.tar
```

## Run

**Back up `data/` first.** The first start renames `agent.db` to `agent.db.migrated`, so the Java agent can no longer read it afterwards.

```sh
docker run -it --name fenpos-agent \
  --device /dev/ttyUSB0 --group-add 20 \
  -e FENPOS_SERVER=... -e FENPOS_PAIR_CODE=... -e TZ=Europe/Helsinki \
  -v "$PWD/data:/app/data" -v "$PWD/logs:/app/logs" \
  ghcr.io/natroutter/fenpos-agent:local
```
