#!/usr/bin/env python3
"""Writes fixture.osm.pbf, the synthetic region file used by the tests.

The contents are made up: no OpenStreetMap data is involved, so the file
carries no licence obligations. Everything is placed around 38.0 N,
140.0 E, next to a test route that runs north along 140.0 E from 38.00 to
38.05 (about 5.5 km).

Run from this folder:  python3 make_fixture.py
The output is deterministic; rerunning it must not change the file.

The .osm.pbf format is written by hand here (it is a few protobuf
messages) so that the fixture needs no third-party tool.
"""

import struct
import zlib

# One degree of longitude at 38 N, in metres.
M_PER_DEG_LON = 87_720.0
M_PER_DEG_LAT = 110_996.0


def east(metres):
    return metres / M_PER_DEG_LON


def north(metres):
    return metres / M_PER_DEG_LAT


# ---------------------------------------------------------------- protobuf

def varint(value):
    out = bytearray()
    value &= (1 << 64) - 1
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def zigzag(value):
    return (value << 1) ^ (value >> 63)


def field_varint(number, value):
    return varint(number << 3) + varint(value)


def field_bytes(number, data):
    return varint((number << 3) | 2) + varint(len(data)) + data


def packed(number, values):
    return field_bytes(number, b"".join(varint(v) for v in values))


def packed_delta(number, values):
    out, previous = [], 0
    for value in values:
        out.append(zigzag(value - previous))
        previous = value
    return packed(number, out)


# -------------------------------------------------------------- the content

class Strings:
    def __init__(self):
        self.items = [b""]  # index 0 is reserved

    def id(self, text):
        data = text.encode("utf-8")
        if data not in self.items:
            self.items.append(data)
        return self.items.index(data)


nodes = []      # (id, lat, lon, {tags})
ways = []       # (id, [node ids], {tags})
relations = []  # (id, [(way id, role)], {tags})
next_node = [1]


def node(lat, lon, tags=None):
    node_id = next_node[0]
    next_node[0] += 1
    nodes.append((node_id, lat, lon, tags or {}))
    return node_id


def rectangle(south, west, height_m, width_m):
    """Node ids of a closed rectangle, counter-clockwise from south-west."""
    corners = [
        node(south, west),
        node(south, west + east(width_m)),
        node(south + north(height_m), west + east(width_m)),
        node(south + north(height_m), west),
    ]
    return corners + [corners[0]]


LAT, LON = 38.0, 140.0

# 100: a forest 1 km east of the route. Kept (land use, wide part).
ways.append((100, rectangle(LAT + north(1000), LON + east(1000), 500, 500),
             {"landuse": "forest", "name": "Synthetic wood"}))
# 101: a house 100 m from the route. Kept (near part).
ways.append((101, rectangle(LAT + north(2000), LON + east(100), 10, 12),
             {"building": "house", "building:levels": "2", "height": "20 ft"}))
# 102: a house 2 km from the route. Dropped (buildings are near-only).
ways.append((102, rectangle(LAT + north(2000), LON + east(2000), 10, 12),
             {"building": "yes"}))
# 103: a forest 10 km from the route. Dropped: near enough to be looked
# at, but it covers no part of the strip.
ways.append((103, rectangle(LAT + north(1000), LON + east(10_000), 500, 500),
             {"natural": "wood"}))
# 104: farmland far larger than the strip, with every corner about 40 km
# away. Kept, cut to the strip's box.
ways.append((104, rectangle(LAT - 0.3, LON - 0.3, 66_600, 52_600),
             {"landuse": "farmland"}))
# 105: something this application knows nothing about. Dropped.
ways.append((105, rectangle(LAT + north(3000), LON + east(50), 20, 20),
             {"amenity": "parking", "some:new:key": "x"}))

# 500: a lake 1.5 km west, as a multipolygon whose outline is split over
# two untagged ways, one of them drawn backwards, with an island.
lake_sw = node(LAT + north(3000), LON - east(1900))
lake_se = node(LAT + north(3000), LON - east(1500))
lake_ne = node(LAT + north(3400), LON - east(1500))
lake_nw = node(LAT + north(3400), LON - east(1900))
ways.append((200, [lake_sw, lake_se, lake_ne], {}))
ways.append((201, [lake_sw, lake_nw, lake_ne], {}))
ways.append((202, rectangle(LAT + north(3150), LON - east(1750), 50, 50), {}))
relations.append((500, [(200, "outer"), (201, "outer"), (202, "inner")],
                  {"type": "multipolygon", "natural": "water"}))
# 501: a route relation. Dropped (not a multipolygon).
relations.append((501, [(200, "")], {"type": "route", "route": "bicycle"}))

# 300: a residential street crossing the route. Kept (near part).
ways.append((300, [node(LAT + north(2500), LON - east(200)),
                   node(LAT + north(2500), LON + east(200))],
             {"highway": "residential", "width": "5.5"}))
# 301: a residential street 2 km away. Dropped (minor roads are near-only).
ways.append((301, [node(LAT + north(2500), LON + east(2000)),
                   node(LAT + north(2500), LON + east(2200))],
             {"highway": "residential"}))
# 302: a primary road 2 km away, on a bridge. Kept (wide part).
ways.append((302, [node(LAT + north(4000), LON + east(2000)),
                   node(LAT + north(4500), LON + east(2000))],
             {"highway": "primary", "bridge": "yes"}))
# 303: a river 2.5 km away. Kept (wide part).
ways.append((303, [node(LAT + north(500), LON - east(2500)),
                   node(LAT + north(1500), LON - east(2500))],
             {"waterway": "river"}))

# Trees: one beside the route (kept) and one 2 km away (dropped).
node(LAT + north(1200), LON + east(20), {"natural": "tree"})
node(LAT + north(1200), LON + east(2000), {"natural": "tree"})

# ------------------------------------------------------------------ encode

def primitive_block(groups, strings):
    table = b"".join(field_bytes(1, item) for item in strings.items)
    return field_bytes(1, table) + b"".join(field_bytes(2, g) for g in groups)


def tags_fields(tags, strings):
    keys = [strings.id(k) for k in sorted(tags)]
    vals = [strings.id(tags[k]) for k in sorted(tags)]
    return packed(2, keys) + packed(3, vals)


def blob(kind, payload):
    body = field_varint(2, len(payload)) + field_bytes(3, zlib.compress(payload, 9))
    header = field_bytes(1, kind) + field_varint(3, len(body))
    return struct.pack(">I", len(header)) + header + body


strings = Strings()

keys_vals = []
for _, _, _, tags in nodes:
    for key in sorted(tags):
        keys_vals += [strings.id(key), strings.id(tags[key])]
    keys_vals.append(0)
dense = (
    packed_delta(1, [n[0] for n in nodes])
    + packed_delta(8, [round(n[1] * 1e7) for n in nodes])
    + packed_delta(9, [round(n[2] * 1e7) for n in nodes])
    + packed(10, keys_vals)
)
node_group = field_bytes(2, dense)

way_group = b"".join(
    field_bytes(3, field_varint(1, way_id) + tags_fields(tags, strings) + packed_delta(8, refs))
    for way_id, refs, tags in ways
)

relation_group = b"".join(
    field_bytes(
        4,
        field_varint(1, relation_id)
        + tags_fields(tags, strings)
        + packed(8, [strings.id(role) for _, role in members])
        + packed_delta(9, [way_id for way_id, _ in members])
        + packed(10, [1 for _ in members]),  # 1 = WAY
    )
    for relation_id, members, tags in relations
)

header = field_bytes(4, b"OsmSchema-V0.6") + field_bytes(4, b"DenseNodes")
data = primitive_block([node_group, way_group, relation_group], strings)

with open("fixture.osm.pbf", "wb") as out:
    out.write(blob(b"OSMHeader", header))
    out.write(blob(b"OSMData", data))
print(f"wrote fixture.osm.pbf: {len(nodes)} nodes, {len(ways)} ways, {len(relations)} relations")
