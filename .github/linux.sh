#!/bin/bash
# linux.sh VERSION BINARY: builds and installs taut-ARCH.deb, and builds taut-ARCH.rpm.
set -eu
version=$1 binary=$2 arch=$(uname -m) deb=$(dpkg --print-architecture)
about="Changes the speed of audio, not its pitch"
home=https://github.com/yev-yev-yev/taut-audio
glibc=$(objdump -T "$binary" | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1 | cut -d_ -f2)
work=$(mktemp -d)

root=$work/deb
install -D "$binary" "$root/usr/bin/taut"
install -Dm644 LICENSE "$root/usr/share/doc/taut/copyright"
install -Dm644 skills/taut/SKILL.md "$root/usr/share/taut/SKILL.md"
mkdir "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<END
Package: taut
Version: $version
Architecture: $deb
Maintainer: Yev Spektor <10966686+yev-yev-yev@users.noreply.github.com>
Depends: libc6 (>= $glibc), libgcc-s1
Section: sound
Priority: optional
Homepage: $home
Description: $about
END
dpkg-deb --root-owner-group --build "$root" "taut-$deb.deb"

cat > "$work/taut.spec" <<END
Name: taut
Version: $version
Release: 1
Summary: $about
License: MIT
URL: $home
%description
$about.
%install
install -D "$(realpath "$binary")" %{buildroot}/usr/bin/taut
install -Dm644 "$PWD/LICENSE" %{buildroot}/usr/share/licenses/taut/LICENSE
install -Dm644 "$PWD/skills/taut/SKILL.md" %{buildroot}/usr/share/taut/SKILL.md
%files
/usr/bin/taut
/usr/share/licenses/taut
/usr/share/taut
END
rpmbuild -bb --define "_topdir $work/rpm" --define "debug_package %{nil}" --define "_build_id_links none" "$work/taut.spec"
cp "$work"/rpm/RPMS/*/*.rpm "taut-$arch.rpm"

sudo dpkg -i "taut-$deb.deb"
test "$(/usr/bin/taut --version)" = "taut $version"
rpm -qp --requires "taut-$arch.rpm"
rpm -qpl "taut-$arch.rpm" | grep -qx /usr/bin/taut
