# The image of one FunC contract: the pinned toolchain, the contract and its tools.
#
# evernode/compilers/func stages the build context: this file, toolchain/
# (package.json, package-lock.json, compile.cjs) and contract/ (PINNED.json,
# contracts/, tools/). It passes NODE_IMAGE from package.json. Nothing in the image
# signs or reaches a chain.
ARG NODE_IMAGE

FROM ${NODE_IMAGE} AS toolchain
WORKDIR /toolchain
COPY toolchain/package.json toolchain/package-lock.json ./
# The lockfile fixes every package's version and checksum; no package runs an install script.
RUN npm ci --ignore-scripts --no-audit --no-fund

FROM ${NODE_IMAGE}
# The kit's scripts run the contract's tools from this directory.
WORKDIR /opt/nominator
COPY --from=toolchain /toolchain/node_modules node_modules
COPY toolchain/compile.cjs ./
COPY contract/ ./
# A usable image is evidence that the contract compiles: to the code hash it pins, when it has a PINNED.json.
RUN node compile.cjs . /tmp/code.boc && rm /tmp/code.boc
ENTRYPOINT ["/bin/sh", "-c"]
