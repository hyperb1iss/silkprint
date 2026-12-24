/** What the editor starts with. No emoji and no alerts: their font is a 10 MB download. */
export const SAMPLE = `# A proper cup of tea

Three things decide how a cup turns out: **the leaf**, *the water*, and how long you forget about both of them.

| Leaf | Water | Steep |
|:--|--:|--:|
| Green | 75 °C | 2 min |
| Oolong | 90 °C | 3 min |
| Black | 98 °C | 4 min |

## The method

\`\`\`mermaid
flowchart LR
    leaf[Leaf] --> pot[Pot]
    water[Water] --> pot
    pot --> first([First cup])
    pot --> second([Second cup])
\`\`\`

## When can I drink it?

A cup cools the way Newton said it would,[^1] quickly at first and then ever more slowly:

$$T(t) = T_{room} + (T_0 - T_{room}) \\, e^{-kt}$$

Solved for the time, in Python:

\`\`\`python
from math import log

def minutes_until(warm, start=95, room=21, k=0.045):
    """How long until a cup is cool enough to drink."""
    return log((start - room) / (warm - room)) / k

print(f"{minutes_until(60):.0f} minutes")  # 14 minutes
\`\`\`

> If you have read this far, the tea is ready.

[^1]: In 1701, in a short paper without his name on it.
`;
