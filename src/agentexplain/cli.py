"""Command-line entry point for agentexplain."""

import argparse

from agentexplain import __version__


def main() -> None:
    parser = argparse.ArgumentParser(
        prog="agentexplain",
        description="Local-first cost profiler for AI coding agents.",
    )
    parser.add_argument(
        "--version", action="version", version=f"%(prog)s {__version__}"
    )
    parser.parse_args()
    print("agentexplain is in early development, coming soon.")
