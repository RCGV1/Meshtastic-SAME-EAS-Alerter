#!/usr/bin/env python3
"""Boot a disposable Raspberry Pi OS Lite ARM64 image and run the offline test."""

import gzip
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from player import APP, ROOT, fixture

TARGET = "aarch64-unknown-linux-musl"


def run(image, directory):
    subprocess.run(
        [
            "cargo",
            "build",
            "--locked",
            "--release",
            "--target",
            TARGET,
            "--config",
            f'target.{TARGET}.linker="rust-lld"',
        ],
        cwd=ROOT,
        check=True,
    )
    disk = directory / "sd.img"
    shutil.copyfile(image, disk)
    with disk.open("r+b") as file:
        mbr = file.read(512)
        offset = int.from_bytes(mbr[454:458], "little") * 512
        if not offset or mbr[510:] != b"\x55\xaa":
            raise ValueError("Expected an uncompressed Pi OS MBR disk image")
        file.truncate(1 << (disk.stat().st_size - 1).bit_length())
    copy = ["mcopy", "-i", f"{disk}@@{offset}"]
    dtb = "bcm2710-rpi-3-b.dtb"
    subprocess.run(copy + ["::kernel8.img", "::" + dtb, str(directory)], check=True)
    subprocess.run(
        [
            "fdtput",
            "-t",
            "s",
            str(directory / dtb),
            "/soc/serial@7e201000/bluetooth",
            "status",
            "disabled",
        ],
        check=True,
    )
    kernel = (directory / "kernel8.img").read_bytes()
    if kernel.startswith(b"\x1f\x8b"):
        kernel = gzip.decompress(kernel)
    (directory / "kernel").write_bytes(kernel)
    (directory / "radio.raw").write_bytes(fixture(marine=True, noise=100))
    subprocess.run(
        copy + [str(ROOT / "target" / TARGET / "release" / APP), "::alert"], check=True
    )
    subprocess.run(copy + [str(directory / "radio.raw"), "::radio.raw"], check=True)
    command = [
        "qemu-system-aarch64",
        "-M",
        "raspi3b",
        "-nographic",
        "-monitor",
        "none",
        "-nic",
        "none",
        "-no-reboot",
        "-kernel",
        str(directory / "kernel"),
        "-dtb",
        str(directory / dtb),
        "-drive",
        f"file={disk},format=raw,if=sd",
        "-append",
        "earlycon=pl011,mmio32,0x3f201000 console=ttyAMA1,115200 root=/dev/mmcblk0p2 rootwait ro init=/bin/sh panic=1",
    ]
    script = b"""
mount -t proc proc /proc
mount -t sysfs sysfs /sys
cat /etc/os-release
modprobe vfat
mount -t vfat -o ro /dev/mmcblk0p1 /mnt && /mnt/alert --simulate --test-channel 2 </mnt/radio.raw
echo END-OF-RUN
"""
    with subprocess.Popen(
        command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT
    ) as vm:
        try:
            import os
            import selectors
            import time

            output = b""
            sent = False
            deadline = time.monotonic() + 150
            with selectors.DefaultSelector() as selector:
                selector.register(vm.stdout, selectors.EVENT_READ)
                while selector.select(max(0, deadline - time.monotonic())):
                    block = os.read(vm.stdout.fileno(), 4096)
                    if not block:
                        break
                    sys.stdout.buffer.write(block)
                    sys.stdout.flush()
                    output += block
                    if not sent and b"# " in output[-80:]:
                        vm.stdin.write(script)
                        vm.stdin.flush()
                        sent = True
                    if (
                        b"ANZ530"
                        in output.partition(
                            b"[SIM channel=2 hops=3] Required Weekly Test"
                        )[2]
                    ):
                        break
            if (
                b"[SIM channel=2 hops=3] Required Weekly Test" not in output
                or b"ANZ530" not in output
            ):
                raise RuntimeError("Pi simulation did not receive the expected test")
        finally:
            vm.terminate()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(sys.argv[1]), Path(tmp))
