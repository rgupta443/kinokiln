"""Kinokiln model workers.

The daemon starts one worker process per loaded engine::

    python -m kinokiln_worker --engine <id> --manifest <path/to/manifest.toml>

and talks to it with newline-delimited JSON (see ``protocol.py``). Each engine is a class
implementing :class:`kinokiln_worker.base.Engine`, named by the manifest's ``impl`` field.
"""
