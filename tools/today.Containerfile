# The desktop people have now, for the browser's end-to-end tests: GNOME's compositor on Wayland, and an
# accessibility bus whose switch works otherwise from at-spi2-core 2.61 on (docs/internals.md, « How the browser
# is reached on Linux »). The last Fedora: move it on when the next one is out.
#   docker build -t today -f tools/today.Containerfile tools
#   docker run --rm --init --network none --cap-add SYS_ADMIN --security-opt seccomp=unconfined \
#     --security-opt apparmor=unconfined --shm-size 1g -v "$PWD:/src:ro" -w /src \
#     -e BASCULE_BIN=/src/target/debug/bascule -e BASCULE_E2E_DESKTOP=wayland today tools/cic-e2e-linux.sh --reach
FROM registry.fedoraproject.org/fedora:45
RUN dnf install -y --setopt=install_weak_deps=False at-spi2-core dbus-daemon mutter openssl python3-gobject \
    https://dl.google.com/linux/direct/google-chrome-stable_current_x86_64.rpm && dnf clean all
# Chrome does not run as root.
RUN useradd --create-home --uid 1001 person
USER person
