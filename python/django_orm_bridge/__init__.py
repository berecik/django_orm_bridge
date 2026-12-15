from importlib.metadata import PackageNotFoundError, version

from .decorators import Expression, Member, expression, members_of, shared

try:
    __version__ = version("django-orm-bridge")
except PackageNotFoundError:   # imported from a source tree that is not installed
    __version__ = "unknown"

__all__ = ["Expression", "Member", "__version__", "expression", "members_of", "shared"]
