# SPDX-License-Identifier: Apache-2.0
"""Runs beside a plugin written in Python: reads the Host's messages, calls the plugin's functions, writes back what they say.

A plugin has OPERATIONS, BEFORE, AFTER, LISTENERS and PROVIDERS, each a dict from a declared name to a function.
"""
import json
import os
import runpy
import sys
import traceback
import types

_in, _out = sys.stdin.buffer, os.fdopen(os.dup(1), "wb")
sys.stdout = sys.stderr  # the protocol owns the standard output


class Refused(Exception):
    def __init__(self, error):
        super().__init__(error["message"])
        self.error = error


def refuse(category, reason, message):
    """Stop the work: nothing it wrote is kept. `reason` must be one the plugin declares, or None."""
    raise Refused({"category": category, "reason": reason, "message": message})


def send(m):
    _out.write(json.dumps(m, ensure_ascii=False).encode() + b"\n")
    _out.flush()


def receive():
    line = _in.readline()
    if not line:
        sys.exit(0)
    return json.loads(line)


class Tx:
    """What a plugin works through. Every method is a request to the Host, which checks it."""

    _asked = 0

    def __init__(self, invocation, context):
        self._id = invocation
        self.__dict__.update(context)

    def _ask(self, what, **given):
        Tx._asked += 1
        send({"type": "ask", "id": self._id, "n": Tx._asked, "do": what, "with": given})
        m = receive()
        if "error" in m:
            raise Refused(m["error"])
        return m["ok"]

    def get(self, collection, id):
        return self._ask("get", collection=collection, id=id)

    def query(self, collection, where=(), order=None, limit=None, offset=None):
        return self._ask("query", collection=collection, where=list(where), order=order, limit=limit, offset=offset)

    def count(self, collection, where=()):
        return self._ask("count", collection=collection, where=list(where))

    def create(self, collection, body):
        return self._ask("create", collection=collection, body=body)

    def put(self, collection, id, body, expect="any"):
        return self._ask("put", collection=collection, id=id, body=body, expect=expect)

    def delete(self, collection, id):
        return self._ask("delete", collection=collection, id=id)

    def emit(self, kind, audience, data):
        return self._ask("emit", kind=kind, audience=audience, data=data)

    def call(self, operation, input):
        return self._ask("call", operation=operation, input=input)

    def use(self, alias, member, input):
        """Call a member of an import."""
        return self._ask("import", alias=alias, member=member, input=input)

    def extension(self, point, input):
        return self._ask("extension", point=point, input=input)

    def call_as_self(self, operation, input):
        return self._ask("call_as_self", operation=operation, input=input)

    def fetch(self, **request):
        return self._ask("fetch", **request)

    def settings(self):
        return self._ask("settings")

    def new_id(self):
        return self._ask("new_id")

    def log(self, level, key, fields=None):
        return self._ask("log", level=level, key=key, fields=fields or {})


KINDS = {"operation": "OPERATIONS", "before": "BEFORE", "after": "AFTER", "listener": "LISTENERS", "provider": "PROVIDERS"}


def main(entry):
    nuah = types.ModuleType("nuah")
    nuah.refuse, nuah.Refused = refuse, Refused
    sys.modules["nuah"] = nuah
    sys.path.insert(0, os.path.dirname(entry))
    plugin = runpy.run_path(entry, run_name="plugin")
    while True:
        m = receive()
        if m["type"] == "hello":
            send({"type": "ready", "protocol": 1, "handlers": [f"{k}:{n}" for k, v in KINDS.items() for n in plugin.get(v, {})]})
        elif m["type"] == "invoke":
            try:
                f = plugin[KINDS[m["kind"]]][m["name"]]
                tx = Tx(m["id"], m["context"])
                out = f(tx, m["input"], m["output"]) if m["kind"] == "after" else f(tx, m["input"])
                send({"type": "result", "id": m["id"], "output": out})
            except Refused as e:
                send({"type": "failed", "id": m["id"], "error": e.error})
            except Exception:
                traceback.print_exc()
                send({"type": "failed", "id": m["id"], "error": {"category": "internal", "reason": None, "message": "the plugin failed"}})


if __name__ == "__main__":
    main(sys.argv[1])
