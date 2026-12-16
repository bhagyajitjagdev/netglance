# Copr's "make srpm" method runs this target in a chroot with network
# access, so the crates are vendored here; the RPM build itself is offline.
# https://docs.pagure.org/copr.copr/user_documentation.html#make-srpm
#
#   make -f .copr/Makefile srpm outdir=DIR [spec=packaging/netglance.spec]
#
# Installs nothing when the tools are already there, and changes no git
# configuration (safe.directory is set for the one command only). The
# crates go to vendor/ in the checkout (ignored by git), after the archive
# of HEAD is made, so they are never in it.

spec ?= packaging/netglance.spec
outdir ?= $(CURDIR)
top := $(abspath $(dir $(lastword $(MAKEFILE_LIST)))/..)

srpm:
	@for tool in git cargo rpmbuild xz; do \
	  command -v $$tool >/dev/null || { dnf -y install git cargo rpm-build xz; break; }; \
	done
	set -e; cd "$(top)"; \
	version=$$(sed -n 's/^Version: *//p' "$(spec)"); \
	git -c safe.directory="$(top)" archive --format=tar.gz --prefix=netglance-$$version/ \
	    -o "$(outdir)/netglance-$$version.tar.gz" HEAD; \
	cargo vendor --locked --versioned-dirs vendor > /dev/null; \
	tar -cJf "$(outdir)/netglance-$$version-vendor.tar.xz" vendor; \
	rpmbuild -bs --define "_sourcedir $(outdir)" --define "_srcrpmdir $(outdir)" "$(spec)"

.PHONY: srpm
