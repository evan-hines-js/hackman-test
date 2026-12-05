FROM golang:1.25-alpine AS build
COPY main.go /src/main.go
RUN CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o /northline /src/main.go
FROM postgres:17-alpine
COPY --from=build /northline /usr/local/bin/northline
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/northline"]
