"""How to start each browser, all with software drawing and nothing blocked."""

import json
import os
import pathlib

HELIUM = os.environ.get("HELIUM", "/opt/helium/helium")
LADYBIRD = os.environ.get("LADYBIRD", "/opt/ladybird/bin/ladybird")
SPOOK = os.environ.get("SPOOK", "target/release/spook-browser")


# Helium comes with uBlock Origin, and no flag turns it off. This is what its
# page of extensions stores when the user does.
HELIUM_PREFERENCES = {
    "extensions": {"settings": {"blockjmkbacgjkknlgpkjjiijinjdanf": {"disable_reasons": [1]}}},
    "helium": {"completed_onboarding": True, "services": {"enabled": False, "user_consented": True}},
}


def prepare(name: str, profile: pathlib.Path):
    """Writes settings that have no flag to a new profile."""
    if name.startswith("helium"):
        (profile / "Default").mkdir(parents=True)
        (profile / "Default/Preferences").write_text(json.dumps(HELIUM_PREFERENCES))


def command(name: str, profile: pathlib.Path, authority: pathlib.Path, url: str) -> tuple[list[str], dict]:
    """The command and environment for a browser with a profile of its own."""
    if name.startswith("helium"):
        return [
            HELIUM,
            # What an interpreter alone can do.
            *(["--js-flags=--no-opt --no-maglev --no-sparkplug"] if name == "helium-interpreter" else []),
            f"--user-data-dir={profile}",
            "--no-first-run",
            "--no-default-browser-check",
            "--password-store=basic",
            # There is no graphics card, and SwiftShader would be a detour.
            "--disable-gpu",
            "--new-window",
            url,
        ], {}
    if name == "ladybird":
        return [
            LADYBIRD,
            f"--profile-path={profile}",
            f"--certificate={authority / 'ca.pem'}",
            "--disable-content-blocker",
            "--force-cpu-painting",
            url,
        ], {}
    # "spook", or "spook@/path/to/another/build" to compare two.
    path = name.partition("@")[2] or SPOOK
    return [os.path.abspath(path), url], {
        "SPOOK_PROFILE": str(profile),
        "SPOOK_TRUST_ONLY": str(authority / "ca.der"),
    }
