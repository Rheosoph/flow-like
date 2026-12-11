{
  description = "Flow-Like NixOS Kubernetes hosts";

  # nixos-26.11 channel revision, checked on 2026-12-05.
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/dd3cfcafd3168dacca0c76edcb40f60247041ade";
  inputs.disko = {
    # Disko v1.13.0. Formatting is invoked only by the explicit installation command.
    url = "github:nix-community/disko/de5708739256238fb912c62f03988815db89ec9a";
    inputs.nixpkgs.follows = "nixpkgs";
  };
  inputs.nixos-anywhere = {
    # Package the upstream 1.14.0 source without its development/test flake inputs.
    url = "github:nix-community/nixos-anywhere/58bdb570377fd6e8b6c59132daa649617d19833e";
    flake = false;
  };

  outputs = { self, nixpkgs, disko, nixos-anywhere }:
    let
      lib = nixpkgs.lib;
      mkHostWithHardware = { site, node, hardwareModule ? null }:
        let
          profile = node.hardwareProfile or "proxmox";
          hardwarePath = ./hardware + "/${node.name}.nix";
          detectedHardware = if hardwareModule != null then hardwareModule
            else if builtins.pathExists hardwarePath then hardwarePath
            else throw "Generic host ${node.name} requires hardware/${node.name}.nix from nixos-generate-config --show-hardware-config --no-filesystems.";
        in lib.nixosSystem {
          system = node.system;
          specialArgs = { inherit site node; };
          modules = [ ./modules ]
            ++ lib.optional (profile == "generic") detectedHardware
            ++ lib.optionals ((node.storage.mode or "existing") == "managed") [
              disko.nixosModules.disko ./modules/managed-disks.nix
            ];
        };
      mkHost = site: node: mkHostWithHardware { inherit site node; };
      # The installer does not import host storage or hardware configuration.
      mkInstaller = site: node: lib.nixosSystem {
        system = "x86_64-linux";
        specialArgs = { inherit site node; };
        modules = [
          (nixpkgs + "/nixos/modules/installer/cd-dvd/installation-cd-minimal.nix")
          ./modules/installer.nix
        ];
      };
      # The renderer supplies this public manifest in a separate flake bundle.
      site = if builtins.pathExists ./site.json
        then builtins.fromJSON (builtins.readFile ./site.json)
        else null;
      controllerSystems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
      anywherePackages = lib.genAttrs controllerSystems (system:
        nixpkgs.legacyPackages.${system}.callPackage ./modules/nixos-anywhere-package.nix {
          source = nixos-anywhere;
        });
      installNode = nixpkgs.legacyPackages.x86_64-linux.writeShellApplication {
        name = "flow-like-install-node";
        runtimeInputs = with nixpkgs.legacyPackages.x86_64-linux; [
          python3 nix nixos-install-tools util-linux iproute2 openssh coreutils
        ];
        text = ''
          exec python3 ${./install-node.py} --bundle ${self} "$@"
        '';
      };
    in
    {
      lib = { inherit mkHost mkHostWithHardware mkInstaller; };
      nixosModules.default = import ./modules;
      nixosConfigurations = if site == null then { } else
        assert lib.assertMsg (site.schemaVersion == 1) "Unsupported Flow-Like site schema";
        assert lib.assertMsg
          (lib.length (lib.unique (map (node: node.name) site.nodes)) == lib.length site.nodes)
          "Flow-Like node names must be unique";
        builtins.listToAttrs (map (node: {
          name = node.name;
          value = mkHost site node;
        }) site.nodes);

      checks.x86_64-linux.configuration = import ./tests/configuration.nix {
        inherit nixpkgs mkHost mkHostWithHardware mkInstaller;
      };
      checks.x86_64-linux.api-ha = import ./tests/api-ha.nix {
        inherit nixpkgs mkHost;
      };
      checks.x86_64-linux.gvisor-bundle = nixpkgs.legacyPackages.x86_64-linux.callPackage
        ./modules/gvisor-package.nix { };
      checks.x86_64-linux.install-node-wrapper = installNode;
      checks.x86_64-linux.nixos-anywhere = anywherePackages.x86_64-linux;

      apps = lib.genAttrs controllerSystems (system: {
        nixos-anywhere = {
          type = "app";
          program = "${anywherePackages.${system}}/bin/nixos-anywhere";
          meta.description = "Install a managed-disk NixOS node over SSH";
        };
      } // lib.optionalAttrs (system == "x86_64-linux") {
        install-node = {
          type = "app";
          program = "${installNode}/bin/flow-like-install-node";
          meta.description = "Check prepared disks and install a Flow-Like NixOS node";
        };
      });

      packages = lib.genAttrs controllerSystems (system: {
        nixos-anywhere = anywherePackages.${system};
      } // lib.optionalAttrs (system == "x86_64-linux" && site != null)
        (builtins.listToAttrs (map (node: {
          name = "installer-${node.name}";
          value = (mkInstaller site node).config.system.build.isoImage;
        }) site.nodes)));

      formatter = lib.genAttrs controllerSystems (system: nixpkgs.legacyPackages.${system}.nixfmt);
      devShells = lib.genAttrs controllerSystems (system:
        let pkgs = nixpkgs.legacyPackages.${system};
        in {
          default = pkgs.mkShell {
            packages = with pkgs; [ opentofu kubernetes-helm kubectl (python3.withPackages (ps: [ ps.pyyaml ])) age sops ];
          };
        });
    };
}
