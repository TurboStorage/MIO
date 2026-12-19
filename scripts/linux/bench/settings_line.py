#!/usr/bin/env python3
"""One settings line per fio or MapIO run, written to settings.txt before the run starts.

Usage: settings_line.py fio KEY=VALUE...      (prints the fio line)
       settings_line.py mapio KEY=VALUE...    (prints the MapIO line)

The fields and their order are fixed (FIO_KEYS, MAPIO_KEYS). A missing field or an unknown field is an error, so a
line cannot silently drop a setting that changes the result. Values are shell-quoted, so `shlex.split` reads the line
back exactly. A line is never more than one line of text.
"""
import shlex
import sys

FIO_KEYS = (
    "name", "fio_version", "ioengine", "direct", "time_based", "runtime", "cpus",
    "bs", "iodepth", "batch_submit", "batch_complete_max", "numjobs", "rw", "size", "extra",
)
# extra: the test's own fio arguments (--sync=dsync, --fdatasync=1); empty when there are none.
MAPIO_KEYS = ("name", "cpus", "binary", "config", "out", "existing_file")
# existing_file is only for the read comparison; the write comparison has none.
MAPIO_REQUIRED = ("name", "cpus", "binary", "config", "out")


def _line(kind, keys, required, fields):
    unknown = [k for k in fields if k not in keys]
    if unknown:
        raise ValueError(f"{kind}: unknown setting(s) {', '.join(sorted(unknown))}")
    missing = [k for k in required if k not in fields]
    if missing:
        raise ValueError(f"{kind}: missing setting(s) {', '.join(missing)}")
    parts = [kind]
    for k in keys:
        if k not in fields:
            continue
        value = str(fields[k])
        if "\n" in value or "\r" in value:
            raise ValueError(f"{kind}: {k} spans lines; a settings line is one line")
        parts.append(f"{k}={shlex.quote(value)}")
    return " ".join(parts)


def fio_line(fields):
    """The fio settings line. Every FIO_KEYS entry is required."""
    return _line("fio", FIO_KEYS, FIO_KEYS, fields)


def mapio_line(name, cpus, binary, config, out, existing_file=None):
    """The MapIO settings line, with the whole config JSON (not only its path)."""
    fields = {"name": name, "cpus": cpus, "binary": binary, "config": config, "out": out}
    if existing_file is not None:
        fields["existing_file"] = existing_file
    return _line("mapio", MAPIO_KEYS, MAPIO_REQUIRED, fields)


def main(argv):
    """argv = [program, kind, KEY=VALUE...]. Returns the line; the CLI prints it."""
    if len(argv) < 2 or argv[1] not in ("fio", "mapio"):
        raise ValueError("usage: settings_line.py fio|mapio KEY=VALUE...")
    fields = {}
    for arg in argv[2:]:
        if "=" not in arg:
            raise ValueError(f"not KEY=VALUE: {arg}")
        k, v = arg.split("=", 1)
        if k in fields:
            raise ValueError(f"repeated setting {k}")
        fields[k] = v
    if argv[1] == "fio":
        return fio_line(fields)
    return _line("mapio", MAPIO_KEYS, MAPIO_REQUIRED, fields)


if __name__ == "__main__":
    try:
        print(main(sys.argv))
    except ValueError as e:
        print(f"settings_line: {e}", file=sys.stderr)
        sys.exit(2)
