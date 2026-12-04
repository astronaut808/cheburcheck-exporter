# Cheburcheck attribution

This project depends on the Cheburcheck `querying` crate at commit
`6bf1fb4db2470bd67b17461784105868e88b71c9`.

Cheburcheck: https://github.com/LowderPlay/cheburcheck

BSD 3-Clause License

Copyright (c) 2023, Ivan Evstratov

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
   contributors may be used to endorse or promote products derived from
   this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

## GCC runtime in the container image

The image includes Debian's `libgcc-s1` package library from the pinned
Distroless GCC stage. Its copyright and license are in
`/usr/share/doc/gcc-14-base/copyright`.

Corresponding Debian source: https://sources.debian.org/src/gcc-14/14.2.0-19/

## Rust dependencies and standard library in the container image

The image includes notices from the locked Rust dependency graph used by its
builder. See `/usr/share/doc/cheburcheck-exporter/rust-licenses/inventory.tsv`
for package names, versions, license expressions and sources. The same directory
includes the original license and copyright files and the Rust standard
library's `COPYRIGHT-library.html` from the pinned toolchain.
