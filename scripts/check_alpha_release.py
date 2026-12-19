"""Check public launcher release inputs offline. Never print their values."""
import argparse
import ipaddress
import os
import re
from pathlib import Path


def validate(url, season, require_alpha):
    if require_alpha not in ("", "true", "false"):
        raise ValueError("PROJECT_REQUIRE_ALPHA must be true, false or unset")
    if not url and not season and require_alpha != "true":
        return False
    if not url or not season:
        raise ValueError("Alpha requires both PROJECT_ACCOUNT_URL and PROJECT_ALPHA_SEASON")
    match = re.fullmatch(r"https://([a-zA-Z0-9.-]+|\[[a-fA-F0-9:]+\])(?::([0-9]{1,5}))?", url)
    if not match or (match[2] and not 1 <= int(match[2]) <= 65535):
        raise ValueError("Expected an HTTPS origin without a path, credentials, query or fragment")
    host = match[1]
    if host.startswith("[") or re.fullmatch(r"[0-9.]+", host):
        try:
            address = ipaddress.ip_address(host.strip("[]"))
        except ValueError:
            raise ValueError("Invalid service address") from None
        if not address.is_global or address.is_multicast:
            raise ValueError("Expected a public service address")
    elif (len(host) > 253 or "." not in host or host.lower().endswith(".localhost")
          or not host.split(".")[-1].isalpha()
          or any(not re.fullmatch(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?", part)
                 for part in host.split("."))):
        raise ValueError("Expected a fully qualified service hostname")
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}", season):
        raise ValueError("Invalid PROJECT_ALPHA_SEASON")
    return True


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--require-alpha", action="store_true")
    parser.add_argument("--github-env", type=Path)
    args = parser.parse_args()
    url = os.getenv("PROJECT_ACCOUNT_URL", "")
    season = os.getenv("PROJECT_ALPHA_SEASON", "")
    try:
        enabled = validate(url, season, "true" if args.require_alpha else os.getenv("PROJECT_REQUIRE_ALPHA", ""))
    except ValueError as error:
        parser.error(str(error))
    if enabled and args.github_env:
        with args.github_env.open("a", encoding="utf-8") as output:
            output.write(f"PROJECT_ACCOUNT_URL={url}\nPROJECT_ALPHA_SEASON={season}\n")
    print("Release inputs validated for Standard + Alpha" if enabled else "Standard only (Alpha disabled)")
