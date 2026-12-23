---
title: silkprint
subtitle: Every document, beautifully, in your terminal
author: Hyperbliss
date: 2026-12-23
theme: silkcircuit-neon
---

# silkprint

**Read Markdown, PDFs, books, and just about anything else in your terminal.**
When you need paper, the same document becomes a typeset PDF.

![Silk threads from purple to cyan, twisting once](img/banner.png "Electric meets elegant")

> [!TIP]
> Press `t` for themes, `/` to search, `o` for the contents, and `f` to follow a
> link without the mouse.

## Code

```rust
use silkprint::{RenderOptions, ThemeSource, render};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let markdown = std::fs::read_to_string("report.md")?;
    let options = RenderOptions {
        theme: ThemeSource::BuiltIn("silkcircuit-neon".into()),
        ..RenderOptions::default()
    };

    let (pdf, warnings) = render(&markdown, None, &options)?;
    std::fs::write("report.pdf", pdf.bytes)?;
    println!("{} pages, {} warnings", pdf.page_count, warnings.len());
    Ok(())
}
```

```python
from dataclasses import dataclass

@dataclass
class Theme:
    name: str
    variant: str = "dark"

    @property
    def print_safe(self) -> bool:
        return self.variant == "light"

picks = [Theme("silkcircuit-neon"), Theme("academic", "light")]
print([t.name for t in picks if t.print_safe])
```

## Diagrams

Mermaid diagrams are drawn right here, in the colors of the theme.

```mermaid
flowchart LR
    A[Markdown] --> R[silkprint]
    B[PDF] --> R
    C[EPUB, Word, HTML] --> R
    R --> T[Your terminal]
    R --> P[A typeset PDF]
```

## Math

A formula can sit in a sentence, like $e^{i\pi} + 1 = 0$, or stand on its own:

$$\int_{-\infty}^{\infty} e^{-x^2}\,dx = \sqrt{\pi}$$

$$\hat{f}(\xi) = \int_{\mathbb{R}} f(x)\, e^{-2\pi i x \xi}\,dx \qquad \sum_{n=1}^{\infty} \frac{1}{n^2} = \frac{\pi^2}{6}$$

## Tables

| Family          | Themes | A favorite       | Feels like               |
|:----------------|-------:|:-----------------|:-------------------------|
| **SilkCircuit** |      5 | silkcircuit-neon | electric, a little loud  |
| **Developer**   |     10 | tokyo-night      | your editor, but calmer  |
| **Nature**      |      5 | sakura           | a slow walk in April     |
| **Classic**     |      4 | academic         | the good paper           |

## Alerts

> [!NOTE]
> A theme colors the page and everything around it.

> [!WARNING]
> Dark themes look great on a screen and drink ink on paper.
> `silkprint --list-themes` shows which ones are safe to print.

<details>
<summary>Folded away until you ask</summary>

Press `z` to fold or unfold the section you're reading, and `Z` for all of them.

</details>

## Before you go

- [x] Read it in the terminal
- [x] Follow a link into [another file](showcase.md) and come back with `b`
- [ ] Press `p` to see this page the way it would print[^paper]

[^paper]: The preview keeps up while you edit the file, and with every theme
    you try.

More in [the showcase](showcase.md) and the [README](../README.md).
