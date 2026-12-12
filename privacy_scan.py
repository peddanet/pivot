#!/usr/bin/env python3
"""Refuse a push of a fork that contains private terms.

Adapted for forks of other people's projects from ``scripts/privacy_scan.py``
of the dev-conventions bundle v29 (same search, same rules). Three changes:

* ``--tool NAME`` reads the lists of a project (bundle v29, "one shared list
  for all projects"): the shared lists in ``<config>/dev-conventions/privacy/``
  plus the project's own in ``<config>/NAME/privacy/`` - never the lists of
  other tools (the bundle's own scan reads all of them, the bundle describes
  every project);

* ``--repo PATH`` names the working copy to scan (default: the current one);
* ``--own-since REF`` limits the scan to our own work: commit messages and
  identities of the commits that are not in REF (e.g. ``upstream/main``),
  and of the files only the lines added since the merge base with REF
  (working tree included; new or changed images and PDFs are read whole).
  Upstream's files, addresses and screenshots are theirs to publish. When
  the repository shares no history with REF (an orphan branch), every
  tracked file is scanned.

The terms are never part of the repository - a list of them would itself
reveal what it protects. They come from local deny lists, one term per line,
``#`` starts a comment:

* ``$XDG_CONFIG_HOME/dev-conventions/privacy/denylist.txt`` (default
  ``~/.config/dev-conventions/privacy/``) - terms of the bundle;
* the deny lists of every other tool of the owner,
  ``$XDG_CONFIG_HOME/<tool>/privacy/denylist.txt`` (e.g. mediatools): the
  bundle describes all projects, so a term that is private for any of them
  is private here too;
* the private term sources of
  ``$XDG_CONFIG_HOME/dev-conventions/privacy/sources.txt`` (since bundle
  v27): terms that a tool derives itself and that stand in no list file.
  One source per line, ``#`` starts a comment, paths may start with ``~``
  and may be quoted:

  - ``folders PATH [except NAME,NAME]`` - the names of the folders directly
    below PATH (e.g. the library folder of a media tool, whose own scan
    takes these names as terms), without the names after ``except``;
  - ``list PATH`` - one more term file in the format of a deny list (e.g. of
    a tool whose lists do not live in ``<config>/<tool>/privacy/`` yet).

  The file names the places, the code only the two kinds, so nothing
  private enters the repository. A source that cannot be read - unknown
  kind, relative path, missing folder or file - fails the scan (exit 2)
  instead of being skipped.

Allowed phrases come from the allow lists next to them (same format). They
are blanked out before the search, so a listed term stays forbidden
everywhere except inside an allowed phrase - e.g. the term ``level`` with
the allowed phrase ``sea level``.

Scanned are the contents of all tracked files, the tracked file paths, all
commit messages and the identities: author and committer of every commit,
tagger of every tag. PDFs are read with ``pdftotext`` (package
poppler-utils). Images are checked through their text source when the
repository tracks one of the same name (``<name>.svg``, ``<name>.mmd`` or the
VHS recording script ``<name>.tape``); every other image is read with the
text recognition ``tesseract`` (package tesseract-ocr). A missing tool fails
the scan (exit 2) instead of leaving files unread. Matching ignores case; a
term must not be part of a longer word.

Every e-mail address of an identity must be a no-reply address
(``*@users.noreply.github.com``, ``noreply@github.com``,
``noreply@anthropic.com``) or stand on its own line in an allow list.

**A gate must never pass because its input is missing:** without any local
term the scan fails (exit 2). Only in CI (``CI=true``) it is skipped and says
so.

Exit codes: 0 clean or skipped in CI, 1 terms or private addresses found,
2 no local terms, a missing tool or a usage error.

Runs as a normal user; reads the repository and the lists, writes only the
text-recognition cache ``.git/privacy-ocr/``.
"""
from __future__ import annotations

import glob
import hashlib
import os
import re
import shlex
import shutil
import subprocess  # nosec B404 - runs git, pdftotext and tesseract with argument lists, no shell
import sys

NO_REPLY = re.compile(r"^[^@\s]+@users\.noreply\.github\.com$|^noreply@github\.com$"
                      r"|^noreply@anthropic\.com$", re.IGNORECASE)
MIN_LENGTH = 3
IMAGE_SUFFIXES = (".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".tif", ".tiff")
TEXT_SOURCES = (".svg", ".mmd", ".tape")
TOOLS = {"pdftotext": "sudo apt install poppler-utils", "tesseract": "sudo apt install tesseract-ocr"}
OCR_TIMEOUT = 120
SOURCE_KINDS = ("folders", "list")


class SourceError(Exception):
    """A line of sources.txt that cannot be used."""


def parse_sources(text: str) -> list[tuple[int, str, str, frozenset[str]]]:
    """Parse the lines of sources.txt without touching the file system.

    Args:
        text: Content of sources.txt.

    Returns:
        ``(line number, kind, path, excluded names)`` per source line; the path is
        expanded (``~``) but not checked.

    Raises:
        SourceError: Unknown kind, missing or relative path, ``except`` on a
            ``list`` line, or extra words.
    """
    sources = []
    for number, line in enumerate(text.splitlines(), 1):
        words = shlex.split(line, comments=True)
        if not words:
            continue
        kind = words[0]
        if kind not in SOURCE_KINDS:
            raise SourceError(f"line {number}: unknown kind '{kind}' - one of {', '.join(SOURCE_KINDS)}")
        if len(words) < 2:
            raise SourceError(f"line {number}: {kind} needs a path")
        path = os.path.expanduser(words[1])
        if not os.path.isabs(path):
            raise SourceError(f"line {number}: the path must be absolute or start with ~")
        excluded: frozenset[str] = frozenset()
        rest = words[2:]
        if rest and kind == "folders" and rest[0] == "except" and len(rest) == 2:
            excluded = frozenset(name for name in rest[1].split(",") if name)
        elif rest:
            raise SourceError(f"line {number}: unexpected '{' '.join(rest)}' - "
                              "only 'folders PATH except NAME,NAME' takes more words")
        sources.append((number, kind, path, excluded))
    return sources


class PrivacyScan:  # pylint: disable=too-many-instance-attributes  # one object holds the whole scan state
    """Collects local terms and searches the repository for them.

    Attributes:
        repo: Repository root.
        terms: Terms to search for (lower case).
        pattern: Compiled alternation of all terms, or None.
        allowed: Compiled alternation of the allowed phrases, or None.
        allowed_count: Number of allowed phrases.
        findings: ``(location, term)`` pairs.
        missing: Tools needed but not installed (``pdftotext``, ``tesseract``).
        images: Counts of the images: recognised, from the cache, checked
            through their text source.
        tracked: Paths of the tracked files.
    """

    not_upstream: list[str] = []
    since: str = ""
    tool: str = ""

    def __init__(self, repo: str, terms: list[str], allowed: list[str] | None = None):
        """Prepare the search.

        Args:
            repo: Repository root.
            terms: Terms to search for.
            allowed: Phrases in which a term is permitted.
        """
        self.repo = repo
        self.terms = sorted({t.strip().lower() for t in terms if len(t.strip()) >= MIN_LENGTH},
                            key=len, reverse=True)
        self.pattern = re.compile(
            r"(?<![a-z0-9])(" + "|".join(re.escape(t) for t in self.terms) + r")(?![a-z0-9])",
            re.IGNORECASE) if self.terms else None
        phrases = sorted({a.strip() for a in allowed or [] if a.strip()}, key=len, reverse=True)
        self.allowed = re.compile("|".join(self._phrase(a) for a in phrases),
                                  re.IGNORECASE) if phrases else None
        self.allowed_count = len(phrases)
        self.allowed_addresses = {a.strip().lower() for a in allowed or [] if "@" in a}
        self.findings: list[tuple[str, str]] = []
        self.missing: set[str] = set()
        self.images = [0, 0, 0]
        self.tracked: set[str] = set()

    @staticmethod
    def _phrase(text: str) -> str:
        """Build the regular expression of one allowed phrase.

        Word boundaries are required only where the phrase begins or ends
        with a letter or digit, so ``work-tree`` does not cover ``network-tree``
        while ``key=`` may be followed by anything.

        Args:
            text: Allowed phrase.

        Returns:
            Regular expression.
        """
        start = r"(?<![a-z0-9])" if text[0].isalnum() else ""
        end = r"(?![a-z0-9])" if text[-1].isalnum() else ""
        return start + re.escape(text) + end

    @staticmethod
    def config_home() -> str:
        """Return the XDG configuration folder.

        Returns:
            ``$XDG_CONFIG_HOME`` if it is set to an absolute path, else ``~/.config``.
        """
        value = os.environ.get("XDG_CONFIG_HOME", "")
        return value if os.path.isabs(value) else os.path.join(os.path.expanduser("~"), ".config")

    @staticmethod
    def list_files(kind: str) -> list[str]:
        """Find the local lists of one kind, the bundle's own first.

        Args:
            kind: ``deny`` or ``allow``.

        Returns:
            Existing paths ``<config>/<tool>/privacy/<kind>list.txt``.
        """
        home = PrivacyScan.config_home()
        own = os.path.join(home, "dev-conventions", "privacy", f"{kind}list.txt")
        if PrivacyScan.tool:
            project = os.path.join(home, PrivacyScan.tool, "privacy", f"{kind}list.txt")
            return [path for path in (own, project) if os.path.isfile(path)]
        others = sorted(glob.glob(os.path.join(home, "*", "privacy", f"{kind}list.txt")))
        return [path for path in [own] + [p for p in others if p != own] if os.path.isfile(path)]

    @staticmethod
    def read_lists(kind: str) -> list[str]:
        """Read all local lists of one kind.

        Args:
            kind: ``deny`` or ``allow``.

        Returns:
            Entries without comments and empty lines.
        """
        entries: list[str] = []
        for path in PrivacyScan.list_files(kind):
            with open(path, encoding="utf-8") as handle:
                entries += [entry for entry in (line.split("#", 1)[0].strip() for line in handle)
                            if entry]
        return entries

    @staticmethod
    def read_sources() -> tuple[list[str], list[str]]:
        """Read the terms of the private sources in sources.txt (bundle v27).

        Returns:
            The terms, and one line per source for the report (kind and count,
            never the path, so a screenshot shows no private place).

        Raises:
            SourceError: A line or a source that cannot be used.
        """
        path = os.path.join(PrivacyScan.config_home(), "dev-conventions", "privacy", "sources.txt")
        if not os.path.isfile(path):
            return [], []
        with open(path, encoding="utf-8") as handle:
            sources = parse_sources(handle.read())
        terms: list[str] = []
        report = []
        for number, kind, place, excluded in sources:
            if kind == "folders":
                if not os.path.isdir(place):
                    raise SourceError(f"line {number}: folders - the folder does not exist (not mounted?)")
                found = sorted(entry.name for entry in os.scandir(place)
                               if entry.is_dir(follow_symlinks=False) and entry.name not in excluded)
            else:
                if not os.path.isfile(place):
                    raise SourceError(f"line {number}: list - the file does not exist")
                with open(place, encoding="utf-8") as handle:
                    found = [entry for entry in (line.split("#", 1)[0].strip() for line in handle) if entry]
            terms += found
            report.append(f"source line {number}: {kind}, {len(found)} term(s)")
        return terms, report

    def _git(self, *args: str) -> str:
        """Run a git command in the repository.

        Args:
            *args: git arguments.

        Returns:
            Standard output.
        """
        git = shutil.which("git") or "git"
        return subprocess.run([git, "-C", self.repo, *args], capture_output=True, text=True,  # nosec B603
                              errors="surrogateescape", check=True).stdout

    def _text_of(self, path: str) -> str | None:
        """Return the searchable text of a tracked file.

        Args:
            path: Path relative to the repository.

        Returns:
            Text, or None for binary files that cannot be converted.
        """
        full = os.path.join(self.repo, path)
        with open(full, "rb") as handle:
            data = handle.read()
        lower = path.lower()
        if lower.endswith(".pdf"):
            tool = self._tool("pdftotext")
            if tool is None:
                return None
            return subprocess.run([tool, full, "-"], capture_output=True, text=True,  # nosec B603
                                  errors="replace", check=False).stdout
        if lower.endswith(IMAGE_SUFFIXES):
            if self.text_source(path) is not None:
                self.images[2] += 1          # its source is scanned as text
                return None
            return self._image_text(path, full, data)
        if b"\0" in data:
            return None
        return data.decode("utf-8", errors="replace")

    def text_source(self, path: str) -> str | None:
        """Return the tracked text an image is rendered from, if any.

        Args:
            path: Path of the image relative to the repository.

        Returns:
            ``<name>.svg``, ``<name>.mmd`` or ``<name>.tape`` next to the image if
            tracked, else None.
        """
        stem = os.path.splitext(path)[0]
        if path.lower().endswith(TEXT_SOURCES):
            return None
        return next((stem + suffix for suffix in TEXT_SOURCES if stem + suffix in self.tracked), None)

    def _tool(self, name: str) -> str | None:
        """Return the path of a tool the scan needs, or note that it is missing.

        Args:
            name: ``pdftotext`` or ``tesseract``.

        Returns:
            Path of the program, or None (then the scan fails with exit 2).
        """
        tool = shutil.which(name)
        if tool is None:
            self.missing.add(name)
        return tool

    def _image_text(self, path: str, full: str, data: bytes) -> str | None:
        """Return the text tesseract recognises in an image, from the cache if known.

        Args:
            path: Path relative to the repository.
            full: Absolute path.
            data: Content of the image.

        Returns:
            Recognised text; None if tesseract is missing or cannot read the
            image (the latter is recorded as a finding).
        """
        cache = os.path.join(self._git("rev-parse", "--absolute-git-dir").strip(), "privacy-ocr",
                             hashlib.sha256(data).hexdigest() + ".txt")
        if os.path.exists(cache):
            self.images[1] += 1
            with open(cache, encoding="utf-8") as handle:
                return handle.read()
        tool = self._tool("tesseract")
        if tool is None:
            return None
        result = subprocess.run([tool, full, "stdout"], capture_output=True, text=True,  # nosec B603
                                errors="replace", check=False, timeout=OCR_TIMEOUT)
        if result.returncode != 0:
            self.findings.append((path, "image text not readable by tesseract"))
            return None
        self.images[0] += 1
        os.makedirs(os.path.dirname(cache), exist_ok=True)
        with open(cache, "w", encoding="utf-8") as handle:
            handle.write(result.stdout)
        return result.stdout

    def _search(self, location: str, text: str) -> None:
        """Record every term found in a text.

        Args:
            location: Where the text comes from.
            text: Text to search.
        """
        if self.pattern is None:
            return
        for number, line in enumerate(text.splitlines(), 1):
            if self.allowed is not None:
                line = self.allowed.sub(lambda m: " " * len(m.group(0)), line)
            for match in self.pattern.finditer(line):
                self.findings.append((f"{location}:{number}", match.group(1)))

    def _changed_lines(self, base: str) -> dict[str, set[int] | None]:
        """Return the files changed since a commit and the lines added to them.

        Args:
            base: Commit to compare the working tree with.

        Returns:
            Path -> numbers of the added lines; None for a binary file (read whole).
        """
        changed: dict[str, set[int] | None] = {}
        for line in self._git("diff", "--numstat", base).splitlines():
            added, _, path = line.split("\t", 2)
            changed[path] = None if added == "-" else set()
        path = ""
        for line in self._git("diff", "-U0", "--no-color", base).splitlines():
            if line.startswith("+++ "):
                path = line[6:] if line.startswith("+++ b/") else ""
            elif line.startswith("@@") and path and changed.get(path) is not None:
                new = line.split(" ")[2][1:]
                start, _, count = new.partition(",")
                first, size = int(start), int(count) if count else 1
                lines = changed[path]
                if lines is not None:
                    lines.update(range(first, first + size))
        for path in self._git("ls-files", "--others", "--exclude-standard").splitlines():
            changed[path] = None            # untracked: read whole if it gets added
        return changed

    @staticmethod
    def mask(address: str) -> str:
        """Hide an e-mail address except its shape.

        Args:
            address: The address.

        Returns:
            First letter of the local part and of the domain, the rest
            replaced, e.g. ``p***@g***.com``.
        """
        local, _, domain = address.partition("@")
        name, _, suffix = domain.rpartition(".")
        return f"{local[:1]}***@{name[:1]}***.{suffix}" if name else f"{local[:1]}***@***"

    def identities(self) -> list[tuple[str, str, str]]:
        """List the identities of the history.

        Returns:
            ``(location, name, address)`` for author and committer of every
            commit and the tagger of every annotated tag.
        """
        result: list[tuple[str, str, str]] = []
        log = self._git("log", "--all", *self.not_upstream, "--format=%h%x00%an%x00%ae%x00%cn%x00%ce")
        for line in log.splitlines():
            parts = line.split("\0")
            if len(parts) == 5:
                result.append((f"commit {parts[0]} author", parts[1], parts[2]))
                result.append((f"commit {parts[0]} committer", parts[3], parts[4]))
        tags = self._git("for-each-ref", "refs/tags",
                         "--format=%(refname:short)%00%(taggername)%00%(taggeremail)")
        for line in tags.splitlines():
            parts = line.split("\0")
            if len(parts) == 3 and (parts[1] or parts[2]):
                result.append((f"tag {parts[0]} tagger", parts[1], parts[2].strip("<>")))
        return result

    def check_identities(self) -> None:
        """Search names and addresses for terms; demand no-reply addresses.

        A no-reply address is a pseudonym GitHub publishes for the account
        (``<id>+<login>@users.noreply.github.com``); it and a name equal to
        its login are the identity the conventions prescribe, so they are
        not searched for terms (a deny list may hold the login to keep it
        out of files).
        """
        for location, name, address in self.identities():
            if NO_REPLY.match(address):
                login = address.split("@", 1)[0].rpartition("+")[2].lower()
                if name.strip().lower() != login:
                    self._search(f"{location} name", name)
                continue
            self._search(f"{location} name", name)
            self._search(f"{location} e-mail", address)
            if address.lower() not in self.allowed_addresses:
                self.findings.append((location, f"not a no-reply address: {self.mask(address)}"))

    def run(self) -> int:
        """Scan files, paths, commit messages and identities.

        Returns:
            0 if clean (or skipped in CI), 1 if something was found, 2 if
            there are no local terms outside CI or a tool to read PDFs or
            images is missing.
        """
        if self.pattern is None:
            if os.environ.get("CI") == "true":
                print("privacy scan skipped in CI: no local terms by design "
                      "(the deny list exists only on the developer's machine)")
                return 0
            print("privacy scan FAILED: no local terms - a scan without terms checks nothing.\n"
                  "  create the deny list from the sample (README, \"Publishing\"):\n"
                  "  ~/.config/dev-conventions/privacy/denylist.txt", file=sys.stderr)
            return 2
        self.tracked = {path for path in self._git("ls-files", "-z").split("\0") if path}
        base = ""
        if self.since:
            try:
                base = self._git("merge-base", self.since, "HEAD").strip()
            except subprocess.CalledProcessError:
                print(f"files: no common history with {self.since} - every tracked file is scanned")
        changed = self._changed_lines(base) if base else None
        for path in sorted(self.tracked):
            if changed is not None and path not in changed:
                continue
            self._search(f"path {path}", path)
            text = self._text_of(path)
            if text is None:
                continue
            lines = changed.get(path) if changed is not None else None
            if lines is not None:
                # keep the line numbers of the file, blank every line we did not add
                text = "\n".join(line if number in lines else ""
                                  for number, line in enumerate(text.splitlines(), 1))
            self._search(path, text)
        if changed is not None:
            print(f"files: own changes since {base[:7]} only ({len(changed)} file(s))")
        log = self._git("log", "--all", *self.not_upstream, "--format=commit %h%n%B")
        self._search("commit messages", log)
        self.check_identities()
        for location, term in self.findings:
            print(f"{location}: {term}")
        if any(self.images):
            print(f"image text: {self.images[0]} image(s) recognised, {self.images[1]} from cache, "
                  f"{self.images[2]} checked through their text source")
        if self.missing:
            for name in sorted(self.missing):
                print(f"privacy scan FAILED: {name} is missing - files it reads were not scanned\n"
                      f"  install it: {TOOLS[name]}", file=sys.stderr)
            return 2
        print(f"privacy scan: {len(self.terms)} term(s), {self.allowed_count} allowed phrase(s), "
              f"{len(self.findings)} finding(s)")
        return 1 if self.findings else 0


def main() -> int:
    """Command-line entry point.

    Returns:
        Exit code.
    """
    args = sys.argv[1:]
    repo, since = os.getcwd(), ""
    while args:
        if args[0] in ("--repo", "--own-since", "--tool") and len(args) > 1:
            if args[0] == "--repo":
                repo = os.path.abspath(args[1])
            elif args[0] == "--tool":
                PrivacyScan.tool = args[1]
            else:
                since = args[1]
            args = args[2:]
        else:
            print("usage: privacy_scan.py [--repo PATH] [--own-since REF] [--tool NAME]", file=sys.stderr)
            return 2
    if since:
        PrivacyScan.not_upstream = ["--not", since]
        PrivacyScan.since = since
        print(f"history: own commits only (not in {since})")
    for kind in ("deny", "allow"):
        for path in PrivacyScan.list_files(kind):
            print(f"{kind} list: {path.replace(os.path.expanduser('~'), '~', 1)}")
    try:
        derived, report = PrivacyScan.read_sources()
    except SourceError as error:
        print(f"privacy scan FAILED: ~/.config/dev-conventions/privacy/sources.txt {error}", file=sys.stderr)
        return 2
    for line in report:
        print(line)
    return PrivacyScan(repo, PrivacyScan.read_lists("deny") + derived, PrivacyScan.read_lists("allow")).run()


if __name__ == "__main__":
    sys.exit(main())
