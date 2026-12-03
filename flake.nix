{
  description = "More than an agentic harness";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
    crane.url = "github:ipetkov/crane";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
      rust-overlay,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
      forEachSystem = f: nixpkgs.lib.genAttrs systems (system: f system);

      pluginNames = map (d: builtins.baseNameOf d) (
        builtins.filter (d: builtins.pathExists (d + "/Cargo.toml")) (
          let
            entries = builtins.readDir ./plugins;
          in
          map (name: ./plugins + "/${name}") (builtins.attrNames entries)
        )
      );

      pluginsWithLua = builtins.filter (
        name: builtins.pathExists (./plugins + "/${name}/lua")
      ) pluginNames;

      mkNefor =
        system:
        let
          overlays = [ (import rust-overlay) ];
          pkgs = import nixpkgs { inherit system overlays; };

          rustToolchain = pkgs.rust-bin.stable.latest.default.override {
            extensions = [
              "rustfmt"
              "clippy"
              "rust-src"
            ];
          };

          craneLib = (crane.mkLib pkgs).overrideToolchain rustToolchain;

          src = pkgs.lib.cleanSourceWith {
            src = craneLib.path ./.;
            filter =
              path: type:
              (craneLib.filterCargoSources path type)
              || (builtins.match ".*\\.lua$" path != null)
              || (builtins.match ".*\\.md$" path != null)
              || (builtins.match ".*\\.jsonl$" path != null);
          };

          darwinDeps = pkgs.lib.optionals pkgs.stdenv.hostPlatform.isDarwin [
            pkgs.apple-sdk_15
          ];

          linuxDeps = pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
            pkgs.xorg.libxcb
          ];

          commonArgs = {
            inherit src;
            pname = "nefor";
            strictDeps = true;
            nativeBuildInputs = [ pkgs.git ];
            buildInputs = darwinDeps ++ linuxDeps;
            NEFOR_VERSION_OVERRIDE = self.shortRev or self.dirtyShortRev or "dev";
          };

          cargoArtifacts = craneLib.buildDepsOnly commonArgs;

          pluginInstallCmds = builtins.concatStringsSep "\n" (
            map (
              name:
              let
                # The MAG runtime crate directory is mag; mag is also the
                # compiler CLI, not the subprocess the example agent launches.
                binary = if name == "mag" then "mag-plugin" else name;
              in
              ''
                mv "$out/bin/${binary}" "$out/share/nefor/plugins/${binary}"
              ''
            ) pluginNames
          );

          buildRevision = self.rev or "";

          nefor = craneLib.buildPackage (
            commonArgs
            // {
              inherit cargoArtifacts;
              doCheck = false;
              NEFOR_BUILD_REVISION = buildRevision;

              postInstall = ''
                mkdir -p $out/share/nefor/plugins
                ${pluginInstallCmds}
                # Remove non-plugin, non-engine binaries (test harnesses, etc.)
                for bin in $out/bin/*; do
                  name=$(basename "$bin")
                  [ "$name" = "nefor" ] || rm -f "$bin"
                done
              '';

              meta = {
                description = "Agent harness substrate — NCP engine + plugins";
                homepage = "https://github.com/amenocturne/nefor";
                license = pkgs.lib.licenses.mit;
                mainProgram = "nefor";
              };
            }
          );
          nefor-engine = pkgs.runCommandLocal "nefor-engine" { } ''
            mkdir -p $out/lua $out/plugins
            cp -r ${./lua/core}     $out/lua/core
            cp -r ${./lua/libs}     $out/lua/libs
            cp -r ${./lua/nefor}    $out/lua/nefor
            cp -r ${./lua/nefor-pm} $out/lua/nefor-pm
            ${builtins.concatStringsSep "\n" (
              map (name: ''
                mkdir -p $out/plugins/${name}
                cp -r ${./plugins + "/${name}/lua"} $out/plugins/${name}/lua
              '') pluginsWithLua
            )}
          '';

          nefor-agent =
            if builtins.match "[0-9a-f]{40}|[0-9a-f]{64}" buildRevision == null then
              throw "The Nix example agent needs a clean Git flake with a full revision. Use a clean checkout or run just run-example for development."
            else
              pkgs.runCommandLocal "nefor-agent" { } ''
                cp -r ${./examples/nefor-agent} "$out"
                chmod u+w "$out/config"
                ${pkgs.bash}/bin/bash ${./tools/stamp-example-packages.sh} "$out/config/packages.lua" ${buildRevision}
              '';
        in
        {
          inherit
            nefor
            nefor-engine
            nefor-agent
            craneLib
            darwinDeps
            linuxDeps
            pkgs
            ;
        };
    in
    {
      packages = forEachSystem (
        system:
        let
          n = mkNefor system;
        in
        {
          default = n.nefor;
          nefor = n.nefor;
          nefor-engine = n.nefor-engine;
          nefor-agent = n.nefor-agent;
        }
      );

      homeManagerModules.default = import ./hm-module.nix { inherit self; };

      devShells = forEachSystem (
        system:
        let
          n = mkNefor system;
        in
        {
          default = n.craneLib.devShell {
            packages =
              with n.pkgs;
              [
                just
                cargo-nextest
                cargo-watch
              ]
              ++ n.darwinDeps
              ++ n.linuxDeps;
          };
        }
      );
    };
}
