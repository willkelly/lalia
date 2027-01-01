FROM ubuntu:26.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends systemd systemd-sysv dbus python3 ca-certificates openssl ansible-core && systemctl mask systemd-resolved.service systemd-networkd.service
