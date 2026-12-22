"""Run this case through the shared verifier entry point."""
from pathlib import Path
import sys

root = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(root.parent))

from runner import main

sys.exit(main(["--inside-compose", "--case", root.name, *sys.argv[1:]]))
