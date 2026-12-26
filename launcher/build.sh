#!/bin/sh
# Runs inside the Go container started by build.ps1. Output goes to /out.
set -e
cd /src
export CGO_ENABLED=0
[ -x /go/bin/go-winres ] || go install github.com/tc-hib/go-winres@v0.3.3
/go/bin/go-winres make --in winres.json --arch amd64
export GOOS=windows GOARCH=amd64
go vet . & v=$!
go test -c -o /out/launcher-tests.exe . & t=$!
go build -trimpath -ldflags "-H windowsgui -s -w -X main.version=${VERSION:-dev}" -o /out/launcher.exe .
go build -trimpath -o /out/pack.exe ./pack
wait $v
wait $t
