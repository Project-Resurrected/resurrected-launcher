"""Disposable release input checks. No service calls or signing material."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from check_alpha_release import validate


URL = "https://league.example.org:8443"
SEASON = "fixture-1"


class ReleaseInputs(unittest.TestCase):
    def test_default_and_pair(self):
        self.assertFalse(validate("", "", ""))
        self.assertTrue(validate(URL, SEASON, ""))
        self.assertTrue(validate(URL, SEASON, "true"))
        self.assertTrue(validate(URL, "x" * 40, ""))
        self.assertTrue(validate(URL, "0", ""))

    def test_missing_inputs(self):
        for inputs in [(URL, "", ""), ("", SEASON, ""), ("", "", "true"), ("", "", "yes")]:
            with self.subTest(inputs=inputs), self.assertRaises(ValueError):
                validate(*inputs)

    def test_invalid_origin(self):
        for url in ["http://league.example.org", URL + "/", URL + "?x", URL + "#x",
                    "https://user@league.example.org", "https://league.example.org:65536",
                    "https://localhost", "https://[::1]", "https://127.0.0.1",
                    "https://a..org", "https://a.org:0", URL + "\n"]:
            with self.subTest(url=url), self.assertRaises(ValueError):
                validate(url, SEASON, "")

    def test_invalid_season(self):
        for season in [" ", "fixture/test", "fixture\nOTHER=x", "x" * 41, "x\n", "Upper", "-x", "x_y"]:
            with self.subTest(season=season), self.assertRaises(ValueError):
                validate(URL, season, "")

    def test_workflow_export(self):
        with tempfile.TemporaryDirectory() as folder:
            output = Path(folder) / "env"
            command = [sys.executable, Path(__file__).with_name("check_alpha_release.py"),
                       "--github-env", output]
            env = dict(os.environ, PROJECT_ACCOUNT_URL="", PROJECT_ALPHA_SEASON="", PROJECT_REQUIRE_ALPHA="")
            subprocess.run(command, env=env, check=True)
            self.assertFalse(output.exists())
            result = subprocess.run(command + ["--require-alpha"], env=env, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(output.exists())
            env.update(PROJECT_ACCOUNT_URL=URL, PROJECT_ALPHA_SEASON=SEASON)
            subprocess.run(command + ["--require-alpha"], env=env, check=True)
            self.assertEqual(output.read_text(), f"PROJECT_ACCOUNT_URL={URL}\nPROJECT_ALPHA_SEASON={SEASON}\n")


if __name__ == "__main__":
    unittest.main()
