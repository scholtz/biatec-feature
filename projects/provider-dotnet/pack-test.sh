#!/usr/bin/env bash
# Packs both packages into the directory of the first argument, installs them into a new application and
# evaluates a flag with it. What is published is what was tested here.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1"
out=$(cd "$1" && pwd)
application=$(mktemp -d)
trap 'rm -rf "$application"' EXIT
for project in Biatec.Feature.Provider Biatec.Feature.Provider.Redis; do
  dotnet pack "$here/src/$project" -c Release -o "$out"
done
version=$(sed -n 's|.*<Version>\(.*\)</Version>.*|\1|p' "$here/Directory.Build.props")
cp "$here/smoke/Program.cs" "$application/"
cd "$application"
# A cache of its own, so that no package from before stands in for the one that was packed.
export NUGET_PACKAGES="$application/packages"
cat > smoke.csproj <<PROJECT
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net10.0</TargetFramework>
    <ImplicitUsings>enable</ImplicitUsings>
  </PropertyGroup>
  <ItemGroup>
    <PackageReference Include="Biatec.Feature.Provider" Version="[$version]" />
    <PackageReference Include="Biatec.Feature.Provider.Redis" Version="[$version]" />
  </ItemGroup>
</Project>
PROJECT
cat > nuget.config <<CONFIG
<configuration>
  <packageSources>
    <clear />
    <add key="local" value="$(cygpath -w "$out" 2>/dev/null || echo "$out")" />
    <add key="nuget.org" value="https://api.nuget.org/v3/index.json" />
  </packageSources>
  <!-- The packages of this version may be on nuget.org already: only the packed ones are tested. -->
  <packageSourceMapping>
    <packageSource key="local">
      <package pattern="Biatec.Feature.Provider*" />
    </packageSource>
    <packageSource key="nuget.org">
      <package pattern="*" />
    </packageSource>
  </packageSourceMapping>
</configuration>
CONFIG
dotnet run -c Release
