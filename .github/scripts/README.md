# Packaging niri

Run `package-release.sh` from the upstream checkout in its Nix development
shell after building with `NIRI_BUILD_COMMIT` set to the full checkout SHA.
The script checks the binary revision and libdisplay-info ABI, then writes
the stripped binary, license, session files and completions to a tarball
under `dist/`. The accompanying release notes include the source URL,
checksums and runtime library requirements.
