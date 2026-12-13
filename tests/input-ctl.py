#!/usr/bin/env python3
"""One request to zircon-input's control socket ($ZIRCON_INPUT_SOCKET), reply on stdout.
Usage: input-ctl.py '{"cmd": "pads"}'"""
import json
import os
import socket
import sys

s = socket.socket(socket.AF_UNIX)
s.connect(os.environ["ZIRCON_INPUT_SOCKET"])
s.sendall((sys.argv[1] + "\n").encode())
print(s.makefile().readline().strip())
