"""Check the upstream source inventory in rust/PORTING.md, not gameplay parity."""
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SRC = ROOT / "src"
NETWORK = SRC / "network/mcpe/nethernet"
MAP = (ROOT / "rust/PORTING.md").read_text(encoding="utf-8")


def rows(heading):
    section = MAP.split("## " + heading + "\n", 1)[1].split("\n## ", 1)[0]
    table = [line for line in section.splitlines() if line.startswith("|")]
    for line in table[2:]:
        yield [field.strip() for field in line.strip("|").split("|")]


def names(heading, column):
    return Counter(name.strip() for row in rows(heading) for name in row[column].split(","))


def check(label, upstream, mapped):
    if upstream != mapped:
        raise SystemExit(f"{label} missing {upstream - mapped}, extra {mapped - upstream}")
    print(f"{label} {sum(upstream.values())}")


def main():
    counts = Counter(
        "root" if path.parent == SRC else path.relative_to(SRC).parts[0]
        for path in SRC.rglob("*.php")
    )
    counts["generated"] = len(list((ROOT / "generated").rglob("*.php")))
    inventory = Counter()
    for group, size, implementation, todo in rows("Peta source"):
        if group in inventory or not implementation or not todo:
            raise SystemExit(f"Invalid row for {group}")
        inventory[group] = int(size)
    check("PHP files", counts, inventory)
    commands = Counter(
        path.stem.removesuffix("Command")
        for path in (SRC / "command/defaults").glob("*Command.php")
        if path.stem != "VanillaCommand"
    )
    check("Default commands", commands, names("Perintah bawaan", 1))
    network = Counter(path.stem.removeprefix("NetherNet") for path in NETWORK.glob("*.php"))
    check("NetherNet classes", network, names("NetherNet", 0))


if __name__ == "__main__":
    main()
