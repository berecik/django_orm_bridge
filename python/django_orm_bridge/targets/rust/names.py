"""Case conversion exactly as the `heck` crate does it, which SeaORM's derive macros use."""


def words(text: str) -> list[str]:
    """The words of `text` by heck's rules: split on non-alphanumerics and at case changes."""
    found = []
    for part in "".join(c if c.isalnum() else " " for c in text).split():
        start, mode = 0, None   # mode: the case of the last cased character of the current word
        for i, c in enumerate(part[:-1]):
            following = part[i + 1]
            next_mode = "lower" if c.islower() else "upper" if c.isupper() else mode
            if next_mode == "lower" and following.isupper():
                found.append(part[start:i + 1])
                start, mode = i + 1, None
            elif mode == "upper" and c.isupper() and following.islower():
                found.append(part[start:i])
                start, mode = i, None
            else:
                mode = next_mode
        found.append(part[start:])
    return [w for w in found if w]


def upper_camel(text: str) -> str:
    return "".join(w[0].upper() + w[1:].lower() for w in words(text))


def snake(text: str) -> str:
    return "_".join(w.lower() for w in words(text))
