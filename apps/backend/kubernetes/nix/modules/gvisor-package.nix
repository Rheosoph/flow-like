{ lib, stdenvNoCC, fetchurl, gnutar, bzip2, makeWrapper, iproute2, iptables, procps }:
let
  version = "20261116.0";
  helpers = [
    "gvisor_sentry"
    "runsc-metric-server"
    "checkpointgofer"
    "runsc-netgofer"
    "gvisor-sentry-prewarmer"
    "runsc-fd-parking"
    "gvisor-proc-umounter"
  ];
in
assert lib.assertMsg (stdenvNoCC.hostPlatform.system == "x86_64-linux")
  "The current Flow-Like gVisor bundle supports x86_64-linux.";
stdenvNoCC.mkDerivation {
  pname = "gvisor-complete";
  inherit version;

  # Keep runsc, its shim and all helpers from one upstream point release.
  # The pinned nixpkgs package omits the helpers: NixOS/nixpkgs#596344.
  src = fetchurl {
    url = "https://github.com/gvisor/gvisor/releases/download/release-${version}/gvisor-x86_64.tar.bz2";
    hash = "sha256-4iY4k5RzdZqGAugPK5aptn5K/N9Y8sUdtSsajpAx6kU=";
  };

  nativeBuildInputs = [ gnutar bzip2 makeWrapper ];
  dontUnpack = true;
  dontBuild = true;
  dontStrip = true;
  dontPatchELF = true;

  installPhase = ''
    runHook preInstall
    mkdir -p "$out/bin"
    tar -xjf "$src" -C "$out/bin"
    test -x "$out/bin/runsc"
    test -x "$out/bin/containerd-shim-runsc-v1"
    for helper in ${lib.escapeShellArgs helpers}; do
      test -x "$out/bin/gvisor-bin/$helper"
    done
    # /proc/self/exe still resolves beside gvisor-bin after wrapping.
    wrapProgram "$out/bin/runsc" --prefix PATH : ${lib.makeBinPath [ iproute2 iptables procps ]}
    runHook postInstall
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    "$out/bin/runsc" --version | grep -F 'release-${version}'
    runHook postInstallCheck
  '';

  meta = {
    description = "gVisor runtime with its complete upstream helper bundle";
    homepage = "https://gvisor.dev/";
    license = lib.licenses.asl20;
    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
    platforms = [ "x86_64-linux" ];
    mainProgram = "runsc";
  };
}
