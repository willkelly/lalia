# The compiler that builds the Linux download, for check.sh. Building this needs the network, once:
#   docker build -t lalia-runner-check - < tool/linux-runner/Dockerfile
FROM ubuntu:22.04@sha256:f8094bc50f643efc04935a4bc01e4050c7e117cfaefc6653c8215aa876f7762f
RUN apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -qy --no-install-recommends clang g++ libgtk-3-dev pkg-config && rm -rf /var/lib/apt/lists/*
ENV LALIA_RUNNER_CHECK=1
