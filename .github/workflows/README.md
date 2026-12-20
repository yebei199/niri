# Publishing niri

On `prod`, set `.github/niri-rev` to the full commit ID reviewed on
[niri main](https://github.com/niri-wm/niri/commits/main/). Push that change
to trigger `prod-release.yml`. The pc3 runner builds the separate upstream
checkout using its locked dependencies. No fork patches enter the build.

The public release tag is `upstream-<commit>`. Use the binary asset and
its SHA-256 in nixos_config after the release succeeds. GitHub's automatic
source archives describe the packaging branch. The release notes link to
the exact upstream source used for the binary.

The self-hosted test workflow skips prod. The original upstream workflows
are disabled here.
