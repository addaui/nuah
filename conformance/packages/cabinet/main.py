# SPDX-License-Identifier: Apache-2.0
"""Another provider of the books, of a later version of their contract that a caller of the first one can use."""

TITLES = ["Emma", "Persuasion", "Sanditon"]

OPERATIONS = {"cabinet.list": lambda _tx, _given: {"titles": TITLES}, "cabinet.newest": lambda _tx, _given: {"title": TITLES[-1]}}
