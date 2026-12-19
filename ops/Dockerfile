FROM node:22-alpine@sha256:c610fcdfb1d5b4740dd70c284ed3cb16bb857e0f7166196e36a5501df7a3aa32
RUN apk add --no-cache curl ffmpeg && ffmpeg -hide_banner -encoders | grep -q libx264
WORKDIR /app
COPY package.json package-lock.json ./
RUN npm ci --omit=dev --ignore-scripts --no-fund && npm cache clean --force
COPY server/ server/
COPY site/ site/
USER node
CMD ["node", "server/main.js"]
