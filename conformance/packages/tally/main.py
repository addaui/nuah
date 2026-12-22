# SPDX-License-Identifier: Apache-2.0
"""Counts in a reaction to what was committed."""


def add(tx, given):
    tx.emit("tally.added", {"type": "subject", "subject": tx.subject}, {"by": given["by"]})
    return {}


def current(tx):
    found = tx.get("tally.totals", "all")
    return found["body"]["n"] if found else 0


def count(tx, delivery):
    tx.put("tally.totals", "all", {"n": current(tx) + delivery["event"]["data"]["by"]})


def total(tx, _given):
    return {"n": current(tx)}


OPERATIONS = {"tally.add": add, "tally.total": total}
LISTENERS = {"tally.count": count}
