{
  description = "JSONPath-inspired query language for JSON, YAML, TOML, and other serialization formats";

  inputs = {
    nixpkgs.url = "https://flakehub.com/f/NixOS/nixpkgs/0";

    crane.url = "github:ipetkov/crane";

    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    alejandra.url = "github:kamadorueda/alejandra/4.0.0";
    alejandra.inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = {self, ...} @ inputs: let
    inherit (inputs.nixpkgs) lib;

    supportedSystems = [
      "x86_64-linux"
      "aarch64-linux"
      "aarch64-darwin"
    ];

    forEachSupportedSystem = f:
      lib.genAttrs supportedSystems (
        system:
          f {
            inherit system;
            pkgs = import inputs.nixpkgs {
              inherit system;
              overlays = [inputs.rust-overlay.overlays.default];
            };
          }
      );
  in {
    formatter =
      forEachSupportedSystem ({system, ...}:
        inputs.alejandra.packages.${system}.default);

    devShells = forEachSupportedSystem (
      {
        pkgs,
        system,
      }: {
        default = pkgs.mkShellNoCC {
          inputsFrom = [self.packages.${system}.default];
          packages = [
            (pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml)
            self.formatter.${system}
            pkgs.just
            pkgs.cargo-nextest
          ];
        };
      }
    );

    packages = forEachSupportedSystem ({
      pkgs,
      system,
    }: let
      craneLib = (inputs.crane.mkLib pkgs).overrideToolchain (
        p: p.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml
      );

      src = lib.fileset.toSource {
        root = ./.;
        fileset = lib.fileset.intersection (lib.fileset.gitTracked ./.) (
          lib.fileset.unions [
            (craneLib.fileset.commonCargoSources ./.)
            (lib.fileset.fileFilter (file: file.hasExt "pest") ./src)
            ./benches
            ./tests
          ]
        );
      };

      commonArgs = {
        inherit src;
        strictDeps = true;
        cargoExtraArgs = "--locked --features all-formats";
        buildInputs = lib.optionals pkgs.stdenv.hostPlatform.isDarwin [
          pkgs.libiconv
        ];
      };

      cargoArtifacts = craneLib.buildDepsOnly commonArgs;
    in {
      default = craneLib.buildPackage (commonArgs
        // {
          inherit cargoArtifacts;
          meta.mainProgram = "jg";
        });
    });
  };
}
