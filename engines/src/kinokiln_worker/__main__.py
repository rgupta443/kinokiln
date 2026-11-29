import os
import sys

# Claim stdout as the protocol channel before any library can print to it: duplicate the
# real stdout for protocol messages, then point fd 1 (and sys.stdout) at stderr so stray
# prints and progress bars from ML libraries land in the daemon's log instead.
_PROTO_FD = os.dup(1)
os.dup2(2, 1)
sys.stdout = sys.stderr

from kinokiln_worker.main import main  # noqa: E402

sys.exit(main(_PROTO_FD))
