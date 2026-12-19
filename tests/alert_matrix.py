"""Opt-in end-to-end routing checks. Run after cargo build --release --locked."""
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
from itertools import product
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from test_mesh_options import pcm
from test_pipeline import BIN

RELEASE = BIN.parents[1] / "release" / BIN.name
CRITICAL = "TOR SVR FFW TSW EWW EAN EVI CDW EQW HMW NUW RHW SPW".split()
OTHER = (
    "AVA AVW BLU BZW CAE CEM CFA CFW DSW FFA FLA FLW FRW FSW FZW HUA HUW "
    "HWA HWW LAE LEW SMW SQW SSA SSW SVA TOA TOE TRA TRW TSA VOW WSA WSW"
).split()
PLAIN = "RWT RMT NPT NST NAT DMO EAT NMN SPS SVS FFS FLS HLS ADR NIC XXX ZZW".split()


def check(case):
    code, mode, fast, offset = case
    when = datetime.now(timezone.utc) + timedelta(minutes=offset)
    cmd = [RELEASE, "--simulate", "--timings", "--alert-app", mode,
           "-t", "5", "--packet-bytes", "48", "--packet-gap-ms", "0"]
    if fast:
        cmd.append("--fast")
    result = subprocess.run(cmd, input=pcm(code, now=when.strftime("%j%H%M")),
                            check=True, capture_output=True, timeout=15)
    ports = [line.split(b"=", 1)[1] for line in result.stderr.splitlines()
             if line.startswith(b"mesh_port=")]
    phone = offset == 0 and (
        (code in CRITICAL and mode != "off") or (code in OTHER and mode == "all")
    )
    expected = [b"TEXT_MESSAGE_APP"] * len(ports)
    if phone:
        expected[:1] = [b"ALERT_APP"]
    if ports != expected or (code not in PLAIN and not ports):
        raise AssertionError((case, ports, expected))
    if code in ("RWT", "RMT") and b"channel=5 " not in result.stdout:
        raise AssertionError((case, "test channel missing"))
    return case


if __name__ == "__main__":
    cases = list(product(CRITICAL + OTHER + PLAIN, ("critical", "all", "off"), (False, True), [0]))
    cases.extend(product(CRITICAL, ["all"], (False, True), (-60, 60)))
    with ThreadPoolExecutor(max_workers=4) as pool:
        for case in pool.map(check, cases):
            print("PASS", *case, flush=True)
    print(f"{len(cases)} routing cases passed")
