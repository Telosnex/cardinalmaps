FROM golang:1.26-alpine AS build
WORKDIR /src
COPY go.mod main.go ./
RUN CGO_ENABLED=0 go build -trimpath -o /public-origin .

FROM alpine:3.23
RUN apk add --no-cache su-exec
COPY --from=build /public-origin /usr/local/bin/
ENV GTFS_RT_DIR=/data/gtfs-rt
# Fly mounts an initially root-owned volume at /data.
CMD ["sh", "-ec", "mkdir -p \"$GTFS_RT_DIR\" && chown 65534:65534 \"$GTFS_RT_DIR\" && exec su-exec 65534:65534 public-origin"]
