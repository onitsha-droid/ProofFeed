FROM node:20-alpine AS builder
WORKDIR /app
COPY package*.json ./
COPY indexer/package*.json ./indexer/
RUN npm ci --workspace=indexer
COPY indexer ./indexer
RUN npm run build --workspace=indexer

FROM node:20-alpine
WORKDIR /app
ENV NODE_ENV=production
COPY --from=builder /app/package*.json ./
COPY --from=builder /app/node_modules ./node_modules
COPY --from=builder /app/indexer/package*.json ./indexer/
COPY --from=builder /app/indexer/dist ./indexer/dist
EXPOSE 3001
CMD ["node", "indexer/dist/index.js"]
