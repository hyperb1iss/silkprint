---
title: Silk
author: Hyperbliss
date: 2026-12-23
toc: false
---

# Silk

One thread, several hundred meters long, spun by a caterpillar in about three
days. This page follows it from the cocoon to the loom and stops at **every kind
of thing** that silkprint can set: *emphasis*, ==highlights==, `code`, and
[links](themes.md) among them.

## Three weaves

| Weave | Over | Under | Feels |
|:------|-----:|------:|:------|
| **Plain** | 1 | 1 | crisp, like taffeta |
| **Twill** | 2 | 1 | soft, and falls well |
| **Satin** | 4 | 1 | glossy on one side |

A weave is a rule, repeated. That makes it easy to write down:

```python
def weave(over, under, threads=24, rows=4):
    """Draw a weave: full blocks where the thread lies on top."""
    repeat = over + under
    for row in range(rows):
        yield "".join(
            "█" if (thread + row) % repeat < over else "░"
            for thread in range(threads)
        )

print("\n".join(weave(over=2, under=1)))
```

> [!TIP]
> Press `t` and move through the themes with this page open. It shows all that
> a theme can change.

> The threads are finer than anything a hand could make, and stronger than they
> look.

## From cocoon to cloth

```mermaid
flowchart LR
    A(cocoon) --> B[reel]
    B --> C[throw]
    C --> D{color first?}
    D -- yes --> E[dye] --> F([weave])
    D -- no --> F
```

1. **Reel.** Warm water loosens the gum, and several threads are wound as one.
2. **Throw.** Twisting gives them strength.
   - Lightly for the *weft*, the thread that crosses
   - Tightly for the *warp*, the thread that is stretched
3. **Weave,** dyed or not.

- [x] Find the end of the thread
- [x] Don't lose it
- [ ] Repeat a few thousand times

## How thin is it?

Silk is sold by weight: a thread of 2 denier weighs 2 grams for every 9,000
meters.[^denier] From the mass $m$, the length $L$, and the density $\rho$ of
about 1.3 g/cm^3^, its diameter follows:

$$
d = \sqrt{\frac{4m}{\pi \rho L}} \approx 15\,\mu\text{m}
$$

A human hair is about five times as thick.

[^denier]: The denier was a small French coin, and its weight became the unit.

## Words of the trade

Sericin
: The gum that holds a cocoon together. Washing it out makes silk soft and
  shiny.

Momme
: The weight of a cloth. ~~More is always better.~~ Between 16 and 22 suits most
  clothes.

<details>
<summary>The other four kinds of alert</summary>

> [!NOTE]
> Something worth knowing.

> [!IMPORTANT]
> Something you need.

> [!WARNING]
> Something to be careful with.

> [!CAUTION]
> Something that goes wrong.

</details>
