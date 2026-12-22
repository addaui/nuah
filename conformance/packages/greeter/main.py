# SPDX-License-Identifier: Apache-2.0
"""Greets a person by the number of books they keep. Written in another language than the plugin it asks."""


def hello(tx, given):
    books = tx.use("books", "list", {})["titles"]
    return {"text": f"Hello, {given['name']}! You keep {len(books)} books.", "who": tx.subject}


def exact(_tx, given):
    out = {"big": str(int(given["big"])), "price": given["price"], "note_given": "note" in given}
    if "note" in given:
        out["note"] = given["note"]
    return out


OPERATIONS = {"greeter.hello": hello, "greeter.exact": exact}
