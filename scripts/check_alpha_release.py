"""Check public launcher release inputs offline. Never print their values."""
import argparse
import os
import re
from pathlib import Path


# Compiled into every installed launcher, so a release can never move off it.
SERVICE_URL = "https://api.projectd2r.com"


def validate(url, season, require_alpha):
    if require_alpha not in ("", "true", "false"):
        raise ValueError("PROJECT_REQUIRE_ALPHA must be true, false or unset")
    # League ships only when asked for: the other two variables stay set between League releases.
    if require_alpha != "true":
        return False
    if not url or not season:
        raise ValueError("Alpha requires both PROJECT_ACCOUNT_URL and PROJECT_ALPHA_SEASON")
    if url != SERVICE_URL:
        raise ValueError(f"PROJECT_ACCOUNT_URL must be exactly {SERVICE_URL}")
    # PD2R plugin/core-rules/alpha/challenge_facts.h, ValidSeason.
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
