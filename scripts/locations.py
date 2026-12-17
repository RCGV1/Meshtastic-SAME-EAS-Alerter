"""Run with uv run --with pyshp scripts/locations.py from the repository root."""

import csv
import io
import urllib.request
import zipfile

import shapefile


def download(url):
    with urllib.request.urlopen(url, timeout=60) as response:
        return response.read()


def write(name, rows):
    assert all(len(code) == 6 and code.isdigit() for code, *_ in rows)
    assert len(rows) == len({row[0] for row in rows})
    with open(f"data/{name}.csv", "w", encoding="utf8", newline="") as file:
        csv.writer(file, lineterminator="\n").writerows(sorted(rows))


# NWS pseudo-state codes, https://www.weather.gov/marine/nws_dissemination
areas = {
    "AN": 73,
    "AM": 75,
    "GM": 77,
    "PZ": 57,
    "PK": 58,
    "PH": 59,
    "PM": 65,
    "PS": 61,
    "LS": 91,
    "LM": 92,
    "LH": 93,
    "LC": 94,
    "LE": 96,
    "LO": 97,
    "SL": 98,
}
zones = download("https://www.weather.gov/source/gis/Shapefiles/WSOM/mz16ap26.zip")
with zipfile.ZipFile(io.BytesIO(zones)) as archive:
    dbf = next(n for n in archive.namelist() if n.endswith(".dbf"))
    records = shapefile.Reader(dbf=io.BytesIO(archive.read(dbf))).records()
write(
    "marine", [(f"0{areas[r.ID[:2]]}{r.ID[3:]}", r.NAME.strip(), r.ID) for r in records]
)
