#!/usr/bin/env python3
"""Patch `tokenizer.ggml.pre` in a Zenz GGUF file so upstream llama.cpp can load it.

Rewrites the string value and recalculates the 32-byte alignment padding before
the tensor data section so every tensor offset remains valid.
"""
import struct
import sys

def patch_gguf_pre(src: str, dst: str, new_pre: bytes = b"default") -> None:
    with open(src, "rb") as f:
        data = f.read()

    magic, ver, n_tensors, n_kv = struct.unpack_from("<4sIQQ", data, 0)
    assert magic == b"GGUF", f"Not a GGUF file: {magic!r}"

    pos = 24
    alignment = 32
    pre_span = None

    def read_str(p):
        n = struct.unpack_from("<Q", data, p)[0]
        return p + 8 + n, data[p + 8 : p + 8 + n]

    def skip_val(p, vt):
        if vt in (0, 1, 7): return p + 1
        if vt in (2, 3): return p + 2
        if vt in (4, 5, 6): return p + 4
        if vt in (10, 11, 12): return p + 8
        if vt == 8: return read_str(p)[0]
        if vt == 9:
            et, cnt = struct.unpack_from("<IQ", data, p)
            p += 12
            if et in (0, 1, 7): return p + cnt
            if et in (2, 3): return p + 2 * cnt
            if et in (4, 5, 6): return p + 4 * cnt
            if et in (10, 11, 12): return p + 8 * cnt
            if et == 8:
                for _ in range(cnt):
                    p = read_str(p)[0]
                return p
        raise ValueError(f"Unsupported GGUF value type: {vt}")

    for _ in range(n_kv):
        pos, key = read_str(pos)
        vt = struct.unpack_from("<I", data, pos)[0]
        pos += 4
        if key == b"general.alignment" and vt == 4:
            alignment = struct.unpack_from("<I", data, pos)[0]
        if key == b"tokenizer.ggml.pre" and vt == 8:
            val_end, old_val = read_str(pos)
            pre_span = (pos, val_end, old_val)
            pos = val_end
        else:
            pos = skip_val(pos, vt)

    assert pre_span is not None, "tokenizer.ggml.pre not found"

    # Walk tensor infos to find where alignment padding begins.
    for _ in range(n_tensors):
        pos, _name = read_str(pos)
        nd = struct.unpack_from("<I", data, pos)[0]
        pos += 4 + 8 * nd + 4 + 8

    tensor_info_end = pos
    old_data_start = (tensor_info_end + alignment - 1) // alignment * alignment

    val_start, val_end, old_val = pre_span
    new_header = (
        data[:val_start]
        + struct.pack("<Q", len(new_pre))
        + new_pre
        + data[val_end:tensor_info_end]
    )
    new_data_start = (len(new_header) + alignment - 1) // alignment * alignment
    pad = b"\x00" * (new_data_start - len(new_header))

    with open(dst, "wb") as f:
        f.write(new_header)
        f.write(pad)
        f.write(data[old_data_start:])

    print(f"Patched tokenizer.ggml.pre: {old_val!r} -> {new_pre!r}")
    print(f"Header tensor data start: {old_data_start} -> {new_data_start} (align={alignment})")

if __name__ == "__main__":
    src = sys.argv[1]
    dst = sys.argv[2]
    pre = sys.argv[3].encode("utf-8") if len(sys.argv) > 3 else b"default"
    patch_gguf_pre(src, dst, pre)
