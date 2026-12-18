# FenPOS Agent

The FenPOS printer agent, written in Rust. It builds to the image `ghcr.io/natroutter/fenpos-agent`.

## Build

The bake target builds for amd64 and arm64 together, and a multi-platform build cannot be loaded
into the local image store. Pick the platform of the machine that will run it, and load it:

```sh
docker buildx bake agent --set agent.platform=linux/amd64 --load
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

**Back up `data/` first.** The first start renames `agent.db` to `agent.db.migrated`, so the previous agent can no longer read it afterwards.

The agent runs as user 10001, so on a fresh host create the two directories and hand them to it:

```sh
mkdir -p data logs && sudo chown 10001 data logs
```

```sh
docker run -d -it --restart unless-stopped --name fenpos-agent \
  --device /dev/ttyUSB0 --group-add 20 \
  -e FENPOS_SERVER=... -e FENPOS_PAIR_CODE=... -e TZ=Europe/Helsinki \
  -v "$PWD/data:/app/data" -v "$PWD/logs:/app/logs" \
  ghcr.io/natroutter/fenpos-agent:local
```

A USB printer-class device appears as `/dev/usb/lp0` and needs the `lp` group (gid 7 on Debian) instead of the serial one:

```sh
  --device /dev/usb/lp0 --group-add 7 \
```

`-it` gives the agent a terminal for its console. Reach it with `docker attach fenpos-agent` and
leave with Ctrl-P, then Ctrl-Q. Ctrl-C at the prompt only clears the line.
