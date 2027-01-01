#!/usr/bin/env python3
"""Writes hill-loop.fit: the same synthetic circle as hill-loop.gpx.

A FIT course file made from nothing but arithmetic: a file_id message, a
course message with the name, and one record message per point. Run it in
this directory to regenerate the file.
"""
import math
import struct

TABLE = [0x0000, 0xCC01, 0xD801, 0x1400, 0xF001, 0x3C00, 0x2800, 0xE401,
         0xA001, 0x6C00, 0x7800, 0xB401, 0x5000, 0x9C01, 0x8801, 0x4400]


def crc(data):
    value = 0
    for byte in data:
        for nibble in (byte & 0x0F, byte >> 4):
            mixed = TABLE[value & 0x0F]
            value = (value >> 4) & 0x0FFF
            value = value ^ mixed ^ TABLE[nibble]
    return value


def definition(local, global_number, fields):
    out = bytes([0x40 | local, 0, 0]) + struct.pack("<HB", global_number, len(fields))
    for number, size, base in fields:
        out += bytes([number, size, base])
    return out


def main():
    data = b""
    # file_id: type = 6 (course).
    data += definition(0, 0, [(0, 1, 0x00)]) + bytes([0, 6])
    # course: name.
    name = b"Synthetic hill loop (FIT)"
    data += definition(1, 31, [(5, 32, 0x07)]) + bytes([1]) + name.ljust(32, b"\0")
    # record: position_lat, position_long, altitude.
    data += definition(2, 20, [(0, 4, 0x85), (1, 4, 0x85), (2, 2, 0x84)])
    # A 4 km circle around 35.0 N, 135.0 E, with one hill: 100 m at the
    # start, 160 m halfway round.
    radius_m = 4000.0 / (2.0 * math.pi)
    count = 200
    for index in range(count + 1):
        angle = 2.0 * math.pi * index / count
        north_m = radius_m * math.cos(angle) - radius_m
        east_m = radius_m * math.sin(angle)
        lat = 35.0 + north_m / 111_320.0
        lon = 135.0 + east_m / (111_320.0 * math.cos(math.radians(35.0)))
        elevation_m = 130.0 - 30.0 * math.cos(angle)
        data += bytes([2]) + struct.pack(
            "<iiH",
            round(lat * 2**31 / 180.0),
            round(lon * 2**31 / 180.0),
            round((elevation_m + 500.0) * 5.0),
        )
    header = struct.pack("<BBHI4s", 14, 0x20, 2100, len(data), b".FIT")
    header += struct.pack("<H", crc(header))
    body = header + data
    with open("hill-loop.fit", "wb") as out:
        out.write(body + struct.pack("<H", crc(body)))


if __name__ == "__main__":
    main()
