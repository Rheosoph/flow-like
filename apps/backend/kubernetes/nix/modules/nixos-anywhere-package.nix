{ callPackage, source, ... }:
(callPackage (source + "/src") { }).overrideAttrs (old: {
  # OpenSSH uses the first value for each option. Upstream's initial insecure
  # defaults otherwise defeat strict --ssh-option settings from the controller.
  postPatch = (old.postPatch or "") + ''
    substituteInPlace src/nixos-anywhere.sh \
      --replace-fail '"-o" "UserKnownHostsFile=/dev/null" "-o" "StrictHostKeyChecking=no"' \
        '"-o" "StrictHostKeyChecking=yes"'
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    script="$out/libexec/nixos-anywhere/nixos-anywhere.sh"
    bash -n "$script"
    grep -F 'declare -a sshArgs=("-o" "IdentitiesOnly=yes" "-i" "$tempDir/nixos-anywhere" "-o" "StrictHostKeyChecking=yes")' "$script" >/dev/null
    if grep -E 'StrictHostKeyChecking=no|UserKnownHostsFile=/dev/null' "$script"; then
      echo "nixos-anywhere must retain host-key verification throughout installation" >&2
      exit 1
    fi
    runHook postInstallCheck
  '';
})
