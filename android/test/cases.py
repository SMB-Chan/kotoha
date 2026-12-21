import json
import sys

with open(sys.argv[1], encoding="utf8") as src:
    for case in json.load(src):
        kana = "".join(chr(ord(c)-96) if "ァ" <= c <= "ヶ" else c for c in case["input"])
        fields = [kana, case["context_text"][-64:], *case["expected_output"]]
        assert all(not any(c in field for c in "\n\r\t") for field in fields)
        print(*fields, sep="\t")
