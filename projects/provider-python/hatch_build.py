"""Puts the engine module and the licence of this repository into the package.

In a checkout they are outside of this directory. The wheel is built from the sdist,
which has them inside already.
"""

from pathlib import Path

from hatchling.builders.hooks.plugin.interface import BuildHookInterface


class CustomBuildHook(BuildHookInterface):
    def initialize(self, version: str, build_data: dict) -> None:
        # An editable installation reads the module from the checkout.
        if version == "editable":
            return
        root = Path(self.root)
        sdist = self.target_name == "sdist"
        module = root.parent / "engine-wasm" / "module" / "biatec_engine.wasm"
        inside = root / "src" / "biatec_feature_provider" / "biatec_engine.wasm"
        target = "biatec_feature_provider/biatec_engine.wasm"
        if module.is_file():
            build_data["force_include"][str(module)] = f"src/{target}" if sdist else target
        elif not inside.is_file():
            raise FileNotFoundError(f"the engine module is missing: {module}")
        licence = root.parent.parent / "LICENSE"
        # A wheel that is built straight from the checkout has it next to the code; one from
        # the sdist has it in its metadata.
        if licence.is_file() and not (root / "LICENSE").is_file():
            build_data["force_include"][str(licence)] = "LICENSE" if sdist else "biatec_feature_provider/LICENSE"
