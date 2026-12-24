#!/usr/bin/env python3
"""Lists enabled device tree nodes whose driver is missing from the kernel config.

    tools/dt-drivers.py KERNEL_SOURCE BUILT.dtb KERNEL_CONFIG

"off" = there is a driver but its option is off; "none" = no driver mentions the node's name.
Neither has to be wrong, but every line should be one we can explain.
"""
import os, re, subprocess, sys

src, dtb, config = sys.argv[1:]
dts = subprocess.run(["dtc", "-q", "-I", "dtb", "-O", "dts", dtb], capture_output=True, text=True, check=True).stdout
on = {m[1] for m in re.finditer(r"^(CONFIG_\w+)=[ym]", open(config).read(), re.M)}

nodes, stack = [], []
for line in map(str.strip, dts.splitlines()):
    if line.endswith("{"):
        stack.append({"name": line[:-1].strip(), "compat": [], "off": bool(stack) and stack[-1]["off"]})
    elif line == "};" and stack:
        n = stack.pop()
        if n["compat"] and not n["off"]:
            nodes.append(n)
    elif stack and line.startswith("compatible = "):
        stack[-1]["compat"] = [c for s in re.findall(r'"([^"]*)"', line) for c in s.split("\\0")]
    elif stack and re.match(r'status = "(disabled|fail|reserved)', line):
        stack[-1]["off"] = True

# compatible -> driver files, from one pass over the tree
hits = subprocess.run(["grep", "-rnE", "--include=*.c", r'compatible *= *"|_DECLARE(_[A-Z]+)?\(', "drivers", "sound", "arch/arm64", "kernel"],
                      cwd=src, capture_output=True, text=True).stdout
files = {}
for line in hits.splitlines():
    path, _, text = line.split(":", 2)
    for c in re.findall(r'"([^"]+)"', text):
        files.setdefault(c, set()).add(path)


def option(path):
    d, base = os.path.split(path)
    obj = base[:-2] + ".o"
    while not os.path.exists(os.path.join(src, d, "Makefile")):  # a subfolder listed in its parent's Makefile
        d, sub = os.path.split(d)
        obj = sub + "/" + obj
    obj = re.escape(obj)
    mk = open(os.path.join(src, d, "Makefile")).read().replace("\\\n", " ")
    m = re.search(r"^obj-\$\((CONFIG_\w+)\)\s*[+:]?=(?:.*\s)?" + obj, mk, re.M)
    if m:
        return m[1]
    part = re.search(r"^([\w-]+)-(?:y|objs|\$\(CONFIG_\w+\))\s*[+:]?=(?:.*\s)?" + obj, mk, re.M)
    if part:
        m = re.search(r"^obj-\$\((CONFIG_\w+)\)\s*[+:]?=.*\b" + re.escape(part[1]) + r"\.o", mk, re.M)
        return m[1] if m else "built in"
    return "built in"


seen = set()
for n in nodes:
    found = [f for c in n["compat"] for f in sorted(files.get(c, ()))]
    opts = {option(f) for f in found}
    if any(o == "built in" or o in on for o in opts):
        continue
    key = (tuple(n["compat"]), tuple(sorted(opts)))
    if key not in seen:
        seen.add(key)
        print(("off " if opts else "none"), n["name"], n["compat"][0], " ".join(sorted(opts)))
print(f"{len(nodes)} enabled nodes, {len(seen)} kinds without a driver")
