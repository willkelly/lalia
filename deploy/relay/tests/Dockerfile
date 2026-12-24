# One image for the two relays and for the computer that sets them up.
FROM ubuntu:26.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    systemd systemd-sysv dbus python3 python3-apt openssh-server openssh-client sudo certbot ca-certificates openssl ansible-core nodejs \
 && rm -f /etc/ssh/ssh_host_* && systemctl enable ssh.service && systemctl mask systemd-resolved.service systemd-networkd.service
COPY ca.pem /usr/local/share/ca-certificates/relay-test.crt
RUN update-ca-certificates
CMD ["/sbin/init"]
