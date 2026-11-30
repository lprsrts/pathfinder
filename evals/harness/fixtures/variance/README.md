# Altitude dashboard

The dashboard shows summary statistics for each sensor channel. Operators
reported that the altitude channel sometimes shows a **negative variance**.

Before asking an agent to change `stats.py`, we want to understand why this
happens so we can judge whatever fix it proposes.

Run `python3 stats.py` to reproduce.
