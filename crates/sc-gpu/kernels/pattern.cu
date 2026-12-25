// The two routing stages of InstantGR (https://github.com/cuhk-eda/InstantGR, src/graph.hpp,
// src/Lshape_route.hpp and src/Lshape_route_detour.hpp at commit
// cfce09f1d089272870a7754054cea4799e7bfa5f), with every input a parameter: the managed globals
// of the source are the fields of `Grid` and `Dag`, passed by value. The arithmetic is
// unchanged. Changed against the source: the layer count is a parameter where the source has
// 9, the node that a slot of the detour graph takes among equal costs is the lowest one
// (`detour_road`, the source takes the last writer), a route that would leave its buffer is
// dropped and reported, and the congestion view is one thread per column of cells.
//
// Copyright (c) 2024, CUHK EDA. BSD 3-Clause License: see the file LICENSE in this folder.
// Modified for SiliconCraft.

struct Grid {
    int L, X, Y, XY, DIR, pad;
    double unit_length_wire_cost, unit_via_cost;
    float *capacity, *demand, *wcost, *vcost;
    double *presum;
    int *pre_demand, *timestamp, *x_edge_len, *y_edge_len, *idx2track;
    double *unit_length_short_costs;
    double *stats; // [0] wire length, [1] overflow cost, [2..] overflow cost of a layer
    int *via_count;
};

#define IDX(l, x, y) ((l) * g.X * g.Y + (x) * g.Y + (y))
#define INF 1e22
#define ROUTE_PER_PIN 27
#define MAX_L 10
#define MAX_SLOTS 8
#define NO_ROAD 2147483647

__device__ double of_cost(float capacity, float demand) {
    if (capacity > 0.001) return __expf(0.5 * (demand - capacity));
    if (demand > 0) return __expf(1.5 * demand);
    return 0;
}

__device__ double incremental_of_cost(const Grid &g, int l, int x, int y, double incre_demand) {
    int idx = IDX(l, x, y);
    return min(1e12, (of_cost(g.capacity[idx], g.demand[idx] + incre_demand) -
                      of_cost(g.capacity[idx], g.demand[idx])) *
                         g.unit_length_short_costs[l]);
}

extern "C" __global__ void update_wcost(Grid g) {
    int idx = blockIdx.x * blockDim.x + threadIdx.x;
    if (idx >= g.L * g.X * g.Y) return;
    int l = idx / g.X / g.Y, x = idx / g.Y % g.X, y = idx % g.Y, dir = (l & 1) ^ g.DIR;
    g.wcost[idx] = incremental_of_cost(g, l, x, y, 1);
    if (dir == 0 && x < g.X - 1) g.wcost[idx] += g.unit_length_wire_cost * g.x_edge_len[x];
    if (dir == 1 && y < g.Y - 1) g.wcost[idx] += g.unit_length_wire_cost * g.y_edge_len[y];
}

extern "C" __global__ void update_vcost(Grid g) {
    int idx = blockIdx.x * blockDim.x + threadIdx.x;
    if (idx >= g.L * g.X * g.Y) return;
    int l = idx / g.X / g.Y, x = idx / g.Y % g.X, y = idx % g.Y;
    if ((l & 1) ^ g.DIR) {
        if (y == 0)
            g.vcost[idx] = incremental_of_cost(g, l, x, y, 1);
        else if (y == g.Y - 1)
            g.vcost[idx] = incremental_of_cost(g, l, x, y - 1, 1);
        else
            g.vcost[idx] = incremental_of_cost(g, l, x, y, 0.5) + incremental_of_cost(g, l, x, y - 1, 0.5);
    } else {
        if (x == 0)
            g.vcost[idx] = incremental_of_cost(g, l, x, y, 1);
        else if (x == g.X - 1)
            g.vcost[idx] = incremental_of_cost(g, l, x - 1, y, 1);
        else
            g.vcost[idx] = incremental_of_cost(g, l, x, y, 0.5) + incremental_of_cost(g, l, x - 1, y, 0.5);
    }
    g.vcost[idx] += g.unit_via_cost;
}

// One block per track: the prefix sum of the wire costs along the track.
extern "C" __global__ void compute_presum(Grid g) {
    extern __shared__ double sum[];
    if (threadIdx.x == 0) sum[0] = 0;
    int l = g.idx2track[blockIdx.x] / g.XY;
    if ((l & 1) ^ g.DIR) {
        int x = g.idx2track[blockIdx.x] % g.XY;
        for (int y = threadIdx.x; y < g.Y - 1; y += blockDim.x) sum[y + 1] = g.wcost[IDX(l, x, y)];
        __syncthreads();
        for (int d = 0; (1 << d) < g.Y; d++) {
            for (int idx = threadIdx.x; idx < g.Y; idx += blockDim.x)
                if (idx >> d & 1) sum[idx] += sum[(idx >> d << d) - 1];
            __syncthreads();
        }
        for (int y = threadIdx.x; y < g.Y; y += blockDim.x) g.presum[IDX(l, x, y)] = sum[y];
    } else {
        int y = g.idx2track[blockIdx.x] % g.XY;
        for (int x = threadIdx.x; x < g.X - 1; x += blockDim.x) sum[x + 1] = g.wcost[IDX(l, x, y)];
        __syncthreads();
        for (int d = 0; (1 << d) < g.X; d++) {
            for (int idx = threadIdx.x; idx < g.X; idx += blockDim.x)
                if (idx >> d & 1) sum[idx] += sum[(idx >> d << d) - 1];
            __syncthreads();
        }
        for (int x = threadIdx.x; x < g.X; x += blockDim.x) g.presum[IDX(l, x, y)] = sum[x];
    }
}

// The same prefix sum over an int array, in place.
extern "C" __global__ void compute_presum_int(Grid g, int *to_sum) {
    extern __shared__ int sum2[];
    if (threadIdx.x == 0) sum2[0] = 0;
    int l = g.idx2track[blockIdx.x] / g.XY;
    if ((l & 1) ^ g.DIR) {
        int x = g.idx2track[blockIdx.x] % g.XY;
        for (int y = threadIdx.x; y < g.Y - 1; y += blockDim.x) sum2[y + 1] = to_sum[IDX(l, x, y)];
        __syncthreads();
        for (int d = 0; (1 << d) < g.Y; d++) {
            for (int idx = threadIdx.x; idx < g.Y; idx += blockDim.x)
                if (idx >> d & 1) sum2[idx] += sum2[(idx >> d << d) - 1];
            __syncthreads();
        }
        for (int y = threadIdx.x; y < g.Y; y += blockDim.x) to_sum[IDX(l, x, y)] = sum2[y];
    } else {
        int y = g.idx2track[blockIdx.x] % g.XY;
        for (int x = threadIdx.x; x < g.X - 1; x += blockDim.x) sum2[x + 1] = to_sum[IDX(l, x, y)];
        __syncthreads();
        for (int d = 0; (1 << d) < g.X; d++) {
            for (int idx = threadIdx.x; idx < g.X; idx += blockDim.x)
                if (idx >> d & 1) sum2[idx] += sum2[(idx >> d << d) - 1];
            __syncthreads();
        }
        for (int x = threadIdx.x; x < g.X; x += blockDim.x) to_sum[IDX(l, x, y)] = sum2[x];
    }
}

__device__ double wire_segment_cost(const Grid &g, int layer, int xmin, int xmax, int ymin, int ymax) {
    return g.presum[IDX(layer, xmax, ymax)] - g.presum[IDX(layer, xmin, ymin)];
}

__device__ void add_unit_demand(const Grid &g, int l, int minx, int maxx, int miny, int maxy, int stamp) {
    atomicAdd(g.pre_demand + IDX(l, minx, miny), 1);
    if (minx == maxx) {
        atomicAdd(g.pre_demand + IDX(l, minx, maxy), -1);
        g.timestamp[IDX(l, minx, maxy)] = stamp;
    }
    if (miny == maxy) {
        atomicAdd(g.pre_demand + IDX(l, maxx, miny), -1);
        g.timestamp[IDX(l, maxx, miny)] = stamp;
    }
}

// One thread per net of the batch: the layers of a tree whose edges are L shapes.
extern "C" __global__ void lshape_route(Grid g, int net_cnt, int net_offset, const int *node_cnt_sum,
                                        const int *nodes, const int *par_nodes, double *dist, int *from,
                                        int *layer_range, int *routes, const int *pin_acc_num,
                                        const int *net_ids, int stamp) {
    const int L = g.L, X = g.X, Y = g.Y, DIR = g.DIR;
    int net_idx = blockIdx.x * blockDim.x + threadIdx.x;
    if (net_idx >= net_cnt) return;
    net_idx += net_offset;
    int node_cnt = node_cnt_sum[net_idx + 1] - node_cnt_sum[net_idx];
    int *net_routes = routes + (long long)pin_acc_num[net_ids[net_idx]] * ROUTE_PER_PIN;
    nodes += node_cnt_sum[net_idx];
    par_nodes += node_cnt_sum[net_idx];
    layer_range += node_cnt_sum[net_idx];
    dist += (long long)(node_cnt_sum[net_idx] - node_cnt_sum[net_offset]) * L * L;
    from += (long long)(node_cnt_sum[net_idx] - node_cnt_sum[net_offset]) * L * L;
    // node_dist[minl * L + maxl] is the via cost of a node that covers the layers [minl, maxl].
    for (int i = 0; i < node_cnt; i++) {
        int l = nodes[i] / X / Y, x = nodes[i] / Y % X, y = nodes[i] % Y;
        double *node_dist = dist + i * L * L;
        for (int minl = 0; minl < L; minl++) {
            node_dist[minl * L + minl] = 0;
            for (int maxl = minl + 1; maxl < L; maxl++)
                node_dist[minl * L + maxl] = node_dist[minl * L + maxl - 1] + g.vcost[IDX(maxl - 1, x, y)];
            for (int maxl = minl; maxl < L; maxl++)
                if (l < L && (minl > l || maxl < l)) node_dist[minl * L + maxl] = INF;
        }
    }
    for (int i = node_cnt - 1; i >= 1; i--) {
        int x = nodes[i] / Y % X, y = nodes[i] % Y;
        int px = nodes[par_nodes[i]] / Y % X, py = nodes[par_nodes[i]] % Y;
        int minx = min(x, px), maxx = max(x, px), miny = min(y, py), maxy = max(y, py);
        double *node_dist = dist + i * L * L, *par_dist = dist + par_nodes[i] * L * L;
        int *prev = from + i * L * L, cur_from[MAX_L];
        double min_cost_cur[MAX_L], min_cost_par[MAX_L * MAX_L];
        for (int l = 0; l < L; l++) {
            min_cost_cur[l] = min_cost_par[l * L + l] = INF;
            for (int minl = 0; minl <= l; minl++)
                for (int maxl = l; maxl < L; maxl++)
                    if (node_dist[minl * L + maxl] < min_cost_cur[l]) {
                        min_cost_cur[l] = node_dist[minl * L + maxl];
                        cur_from[l] = minl * L + maxl;
                    }
        }
        if (x == px || y == py) {
            for (int l = 0; l < L; l++) {
                if (((l & 1) ^ DIR) == 0 && y != py) continue;
                if (((l & 1) ^ DIR) == 1 && x != px) continue;
                min_cost_par[l * L + l] = min_cost_cur[l] + wire_segment_cost(g, l, minx, maxx, miny, maxy);
                prev[l * L + l] = cur_from[l] * L * L + l * L + l;
            }
        } else {
            for (int curl = 0; curl < L; curl++) {
                double cost = min_cost_cur[curl];
                if ((curl & 1) ^ DIR)
                    cost += wire_segment_cost(g, curl, x, x, miny, maxy);
                else
                    cost += wire_segment_cost(g, curl, minx, maxx, y, y);
                // curl and parl have different routing directions.
                for (int parl = (curl & 1) ^ 1; parl < L; parl += 2) {
                    double cost2 = 0;
                    for (int l = min(curl, parl) + 1; l < max(curl, parl); l++)
                        cost2 += ((curl & 1) ^ DIR) ? g.vcost[IDX(l, x, py)] : g.vcost[IDX(l, px, y)];
                    if ((parl & 1) ^ DIR)
                        cost2 += wire_segment_cost(g, parl, px, px, miny, maxy);
                    else
                        cost2 += wire_segment_cost(g, parl, minx, maxx, py, py);
                    if (cost + cost2 < min_cost_par[parl * L + parl]) {
                        min_cost_par[parl * L + parl] = cost + cost2;
                        prev[parl * L + parl] = cur_from[curl] * L * L + curl * L + parl;
                    }
                }
            }
        }
        for (int minl = 0; minl < L; minl++) {
            for (int maxl = minl + 1; maxl < L; maxl++) {
                if (min_cost_par[minl * L + maxl - 1] <= min_cost_par[maxl * L + maxl]) {
                    min_cost_par[minl * L + maxl] = min_cost_par[minl * L + maxl - 1];
                    prev[minl * L + maxl] = prev[minl * L + maxl - 1];
                } else {
                    min_cost_par[minl * L + maxl] = min_cost_par[maxl * L + maxl];
                    prev[minl * L + maxl] = prev[maxl * L + maxl];
                }
            }
            for (int maxl = minl; maxl < L; maxl++) par_dist[minl * L + maxl] += min_cost_par[minl * L + maxl];
        }
    }

    net_routes[0] = 1;
    layer_range[0] = 0;
    for (int minl = 0; minl < L; minl++)
        for (int maxl = minl; maxl < L; maxl++)
            if (dist[minl * L + maxl] < dist[layer_range[0]]) layer_range[0] = minl * L + maxl;
    for (int i = 0; i < node_cnt; i++) {
        int *prev = from + i * L * L;
        if (i > 0) layer_range[i] = prev[layer_range[par_nodes[i]]] / L / L;
        int minl = layer_range[i] / L, maxl = layer_range[i] % L, x = nodes[i] / Y % X, y = nodes[i] % Y;
        if (minl < maxl) {
            net_routes[net_routes[0]++] = IDX(minl, x, y);
            net_routes[net_routes[0]++] = IDX(maxl, x, y);
        }
        if (i == 0) continue;
        int px = nodes[par_nodes[i]] / Y % X, py = nodes[par_nodes[i]] % Y;
        int minx = min(x, px), maxx = max(x, px), miny = min(y, py), maxy = max(y, py);
        int curl = prev[layer_range[par_nodes[i]]] / L % L, parl = prev[layer_range[par_nodes[i]]] % L;
        if (px == x || py == y) {
            net_routes[net_routes[0]++] = IDX(curl, minx, miny);
            net_routes[net_routes[0]++] = IDX(curl, maxx, maxy);
            add_unit_demand(g, curl, minx, maxx, miny, maxy, stamp);
        } else if ((curl & 1) ^ DIR) {
            net_routes[net_routes[0]++] = IDX(curl, x, y);
            net_routes[net_routes[0]++] = IDX(curl, x, py);
            add_unit_demand(g, curl, x, x, miny, maxy, stamp);
            net_routes[net_routes[0]++] = IDX(curl, x, py);
            net_routes[net_routes[0]++] = IDX(parl, x, py);
            net_routes[net_routes[0]++] = IDX(parl, x, py);
            net_routes[net_routes[0]++] = IDX(parl, px, py);
            add_unit_demand(g, parl, minx, maxx, py, py, stamp);
        } else {
            net_routes[net_routes[0]++] = IDX(curl, x, y);
            net_routes[net_routes[0]++] = IDX(curl, px, y);
            add_unit_demand(g, curl, minx, maxx, y, y, stamp);
            net_routes[net_routes[0]++] = IDX(curl, px, y);
            net_routes[net_routes[0]++] = IDX(parl, px, y);
            net_routes[net_routes[0]++] = IDX(parl, px, y);
            net_routes[net_routes[0]++] = IDX(parl, px, py);
            add_unit_demand(g, parl, px, px, miny, maxy, stamp);
        }
    }
}

extern "C" __global__ void commit_all_edge(Grid g, int stamp) {
    int idx = blockIdx.x * blockDim.x + threadIdx.x;
    if (idx >= g.L * g.X * g.Y) return;
    int l = idx / g.X / g.Y, x = idx / g.Y % g.X, y = idx % g.Y;
    if (((l & 1) ^ g.DIR) == 0 && x + 1 < g.X && g.pre_demand[IDX(l, x + 1, y)] > 0) {
        g.demand[IDX(l, x, y)] += g.pre_demand[IDX(l, x + 1, y)];
        g.timestamp[IDX(l, x, y)] = stamp;
        atomicAdd(&g.stats[0], (double)(g.pre_demand[IDX(l, x + 1, y)] * g.x_edge_len[x]));
    }
    if (((l & 1) ^ g.DIR) == 1 && y + 1 < g.Y && g.pre_demand[IDX(l, x, y + 1)] > 0) {
        g.demand[IDX(l, x, y)] += g.pre_demand[IDX(l, x, y + 1)];
        g.timestamp[IDX(l, x, y)] = stamp;
        atomicAdd(&g.stats[0], (double)(g.pre_demand[IDX(l, x, y + 1)] * g.y_edge_len[y]));
    }
}

extern "C" __global__ void commit_via_demand(Grid g, int net_cnt, int net_offset, const int *net_ids,
                                             const int *routes, const int *pin_acc_num, int stamp, int K) {
    const int X = g.X, Y = g.Y;
    int net_id = blockIdx.x * blockDim.x + threadIdx.x;
    if (net_id >= net_cnt) return;
    net_id = net_ids[net_id + net_offset];
    const int *net_routes = routes + (long long)pin_acc_num[net_id] * ROUTE_PER_PIN;
    int via_count = 0;
    for (int i = 1; i < net_routes[0]; i += 2)
        if (net_routes[i] / X / Y != net_routes[i + 1] / X / Y) {
            int x = net_routes[i] / Y % X, y = net_routes[i] % Y, l0 = net_routes[i] / X / Y, l1 = net_routes[i + 1] / X / Y;
            int minl = min(l0, l1), maxl = max(l0, l1);
            via_count += maxl - minl;
            for (int l = minl; l < maxl; l++)
                if (g.timestamp[IDX(l, x, y)] < stamp) {
                    if ((l & 1) ^ g.DIR) {
                        if (y == 0)
                            atomicAdd(g.demand + IDX(l, x, y), (float)K);
                        else if (y == Y - 1)
                            atomicAdd(g.demand + IDX(l, x, y - 1), (float)K);
                        else {
                            atomicAdd(g.demand + IDX(l, x, y - 1), 0.5f * K);
                            atomicAdd(g.demand + IDX(l, x, y), 0.5f * K);
                        }
                    } else {
                        if (x == 0)
                            atomicAdd(g.demand + IDX(l, x, y), (float)K);
                        else if (x == X - 1)
                            atomicAdd(g.demand + IDX(l, x - 1, y), (float)K);
                        else {
                            atomicAdd(g.demand + IDX(l, x - 1, y), 0.5f * K);
                            atomicAdd(g.demand + IDX(l, x, y), 0.5f * K);
                        }
                    }
                }
        }
    atomicAdd(g.via_count, via_count * K);
}

extern "C" __global__ void add_all_overflow_cost(Grid g) {
    int idx = blockIdx.x * blockDim.x + threadIdx.x;
    if (idx >= g.L * g.X * g.Y) return;
    int l = idx / g.X / g.Y, x = idx / g.Y % g.X, y = idx % g.Y;
    if ((((l & 1) ^ g.DIR) == 0 && x + 1 < g.X) || (((l & 1) ^ g.DIR) == 1 && y + 1 < g.Y)) {
        double c = g.unit_length_short_costs[l] * of_cost(g.capacity[idx], g.demand[idx]);
        atomicAdd(&g.stats[1], c);
        atomicAdd(&g.stats[2 + l], c);
    }
}

// ---- The second stage: rip-up and the routes over a detour graph. ----

// Marks in `sum` the edges whose demand is within `threshold` of their capacity or above.
extern "C" __global__ void mark_overflow_edges(Grid g, int *sum, int threshold) {
    int idx = blockIdx.x * blockDim.x + threadIdx.x;
    if (idx >= g.L * g.X * g.Y) return;
    int l = idx / g.X / g.Y, x = idx / g.Y % g.X, y = idx % g.Y;
    if ((((l & 1) ^ g.DIR) == 0 && x + 1 < g.X) || (((l & 1) ^ g.DIR) == 1 && y + 1 < g.Y))
        sum[idx] = (g.capacity[idx] + threshold <= g.demand[idx] ? 1 : 0);
}

// One thread per net: `flag` is 1 for a net whose wires cross more than `most` marked edges
// (`sum` is the prefix sum of the marks along each track).
extern "C" __global__ void mark_overflow_nets(Grid g, int net_cnt, const int *sum, const int *routes,
                                              const int *pin_acc_num, int *flag, int most) {
    const int X = g.X, Y = g.Y;
    int net_id = blockIdx.x * blockDim.x + threadIdx.x;
    if (net_id >= net_cnt) return;
    flag[net_id] = 0;
    const int *net_routes = routes + (long long)pin_acc_num[net_id] * ROUTE_PER_PIN;
    int of_count = 0;
    for (int i = 1; i < net_routes[0]; i += 2) {
        int l = net_routes[i] / X / Y, x0 = net_routes[i] / Y % X, y0 = net_routes[i] % Y;
        int x1 = net_routes[i + 1] / Y % X, y1 = net_routes[i + 1] % Y;
        if (x0 != x1) of_count += sum[IDX(l, max(x0, x1), y0)] - sum[IDX(l, min(x0, x1), y0)];
        if (y0 != y1) of_count += sum[IDX(l, x0, max(y0, y1))] - sum[IDX(l, x0, min(y0, y1))];
        if (of_count > most) {
            flag[net_id] = 1;
            break;
        }
    }
}

// One thread per cell of the plane: the most demand over the capacity among its layers, 0 for
// none.
extern "C" __global__ void congestion_view(Grid g, float *view) {
    int idx = blockIdx.x * blockDim.x + threadIdx.x;
    if (idx >= g.X * g.Y) return;
    float worst = 0;
    for (int l = 0; l < g.L; l++) {
        float resource = g.capacity[l * g.X * g.Y + idx] - g.demand[l * g.X * g.Y + idx];
        if (resource < 0) worst = max(worst, -resource);
    }
    view[idx] = worst;
}

// One thread per net of the batch: adds `K` times the demand of its wires.
extern "C" __global__ void commit_wire_demand(Grid g, int net_cnt, int net_offset, const int *net_ids,
                                              const int *routes, const int *pin_acc_num, int stamp, int K) {
    const int X = g.X, Y = g.Y;
    int net_id = blockIdx.x * blockDim.x + threadIdx.x;
    if (net_id >= net_cnt) return;
    net_id = net_ids[net_id + net_offset];
    const int *net_routes = routes + (long long)pin_acc_num[net_id] * ROUTE_PER_PIN;
    double wirelength = 0;
    for (int i = 1; i < net_routes[0]; i += 2)
        if (net_routes[i] / X / Y == net_routes[i + 1] / X / Y) {
            int l = net_routes[i] / X / Y;
            int x0 = net_routes[i] / Y % X, y0 = net_routes[i] % Y;
            int x1 = net_routes[i + 1] / Y % X, y1 = net_routes[i + 1] % Y;
            for (int x = min(x0, x1); x < max(x0, x1); x++) {
                atomicAdd(g.demand + IDX(l, x, y0), (float)K);
                wirelength += g.x_edge_len[x];
                g.timestamp[IDX(l, x, y0)] = stamp;
            }
            for (int y = min(y0, y1); y < max(y0, y1); y++) {
                atomicAdd(g.demand + IDX(l, x0, y), (float)K);
                wirelength += g.y_edge_len[y];
                g.timestamp[IDX(l, x0, y)] = stamp;
            }
            g.timestamp[IDX(l, x0, y0)] = g.timestamp[IDX(l, x0, y1)] = g.timestamp[IDX(l, x1, y0)] =
                g.timestamp[IDX(l, x1, y1)] = stamp;
        }
    atomicAdd(&g.stats[0], wirelength * K);
}

extern "C" __global__ void fill_f64(double *at, int n, double v) {
    int idx = blockIdx.x * blockDim.x + threadIdx.x;
    if (idx < n) at[idx] = v;
}

extern "C" __global__ void fill_i32(int *at, int n, int v) {
    int idx = blockIdx.x * blockDim.x + threadIdx.x;
    if (idx < n) at[idx] = v;
}

// The detour graphs of the nets of a batch. A node is a cell, on layer L for a node without
// a pin; it has child slots, and each of its parents names the slot of the parent that the
// node is one candidate for. A route takes one candidate per slot. A layer below is 1 more
// than the layer of the grid; `M` is `L + 1`.
struct Dag {
    const int *nodes, *net, *slot_start, *par_start, *par_node, *par_slot, *level;
    double *costs;     // per node and layer: the least cost of the node and what hangs below it
    double *slot_cost; // per slot and layer: the least cost among the candidates
    int *slot_road;    // per slot and layer: the candidate with that cost
    int *best;         // per slot and layer of the node: candidate * M + its layer
    int *layer_out;    // per node: its layer in the route, -1 for a node not taken
    int *routes;
    const int *pin_acc_num;
    int *failed;
};

__device__ void atomicMinDouble(double *address, double val) {
    unsigned long long int *address_as_ull = (unsigned long long int *)address;
    unsigned long long int old = *address_as_ull, assumed;
    do {
        assumed = old;
        if (__longlong_as_double(assumed) <= val) break;
        old = atomicCAS(address_as_ull, assumed, __double_as_longlong(val));
    } while (assumed != old);
}

// One thread per node of a depth, the deepest first: the costs of the node per layer from
// those of its slots, and its offer to the slots of its parents.
extern "C" __global__ void detour_cost(Grid g, Dag d, int shift, int end_shift) {
    const int L = g.L, X = g.X, Y = g.Y, DIR = g.DIR, M = L + 1;
    int node_sequence = blockIdx.x * blockDim.x + threadIdx.x + shift;
    if (node_sequence >= end_shift) return;
    int node_idx = d.level[node_sequence];
    int fixed_layer_low = 1 + d.nodes[node_idx] / X / Y;
    int x = d.nodes[node_idx] / Y % X, y = d.nodes[node_idx] % Y;
    int fixed_layer_high = fixed_layer_low == M ? 0 : fixed_layer_low;
    int cur_child_num = d.slot_start[node_idx + 1] - d.slot_start[node_idx];
    int *cur_best_path = d.best + (long long)d.slot_start[node_idx] * M;
    const double *cur_childCosts = d.slot_cost + (long long)d.slot_start[node_idx] * M;
    const int *cur_childCosts_road = d.slot_road + (long long)d.slot_start[node_idx] * M;
    double *costs = d.costs + (long long)node_idx * M;
    double minChildCosts[MAX_SLOTS];
    int bestPaths[MAX_SLOTS];
    for (int lowLayerIndex = 1; lowLayerIndex <= fixed_layer_low; lowLayerIndex++) {
        for (int cid = 0; cid < cur_child_num; cid++) minChildCosts[cid] = INF;
        double via_cost = 0;
        for (int layerIndex = lowLayerIndex; layerIndex < M; layerIndex++) {
            if (layerIndex > lowLayerIndex) via_cost += g.vcost[IDX(layerIndex - 2, x, y)];
            for (int childIndex = 0; childIndex < cur_child_num; childIndex++) {
                double cur_child_cost = cur_childCosts[childIndex * M + layerIndex];
                if (cur_child_cost < minChildCosts[childIndex]) {
                    minChildCosts[childIndex] = cur_child_cost;
                    bestPaths[childIndex] = cur_childCosts_road[childIndex * M + layerIndex] * M + layerIndex;
                }
            }
            if (layerIndex >= fixed_layer_high) {
                double cost = via_cost;
                for (int childIndex = 0; childIndex < cur_child_num; childIndex++) cost += minChildCosts[childIndex];
                if (cost < INF && cost < costs[layerIndex]) {
                    costs[layerIndex] = cost;
                    for (int childIndex = 0; childIndex < cur_child_num; childIndex++)
                        cur_best_path[childIndex * M + layerIndex] = bestPaths[childIndex];
                }
            }
        }
        for (int layerIndex = M - 2; layerIndex >= lowLayerIndex; layerIndex--) {
            if (costs[layerIndex + 1] < costs[layerIndex]) {
                costs[layerIndex] = costs[layerIndex + 1];
                for (int childIndex = 0; childIndex < cur_child_num; childIndex++)
                    cur_best_path[childIndex * M + layerIndex] = cur_best_path[childIndex * M + layerIndex + 1];
            }
        }
    }
    for (int p = d.par_start[node_idx]; p < d.par_start[node_idx + 1]; p++) {
        int parent = d.par_node[p];
        double *parent_childCosts = d.slot_cost + ((long long)d.slot_start[parent] + d.par_slot[p]) * M;
        int px = d.nodes[parent] / Y % X, py = d.nodes[parent] % Y;
        for (int layer = 1; layer < M; layer++) {
            if (((layer & 1) ^ DIR) == 1 && y != py) continue;
            if (((layer & 1) ^ DIR) == 0 && x != px) continue;
            double cost = costs[layer] + wire_segment_cost(g, layer - 1, min(x, px), max(x, px), min(y, py), max(y, py));
            atomicMinDouble(&parent_childCosts[layer], cost);
        }
    }
}

// The same threads after `detour_cost`: a slot takes the lowest node among those that offer
// its least cost.
extern "C" __global__ void detour_road(Grid g, Dag d, int shift, int end_shift) {
    const int L = g.L, X = g.X, Y = g.Y, DIR = g.DIR, M = L + 1;
    int node_sequence = blockIdx.x * blockDim.x + threadIdx.x + shift;
    if (node_sequence >= end_shift) return;
    int node_idx = d.level[node_sequence];
    int x = d.nodes[node_idx] / Y % X, y = d.nodes[node_idx] % Y;
    const double *costs = d.costs + (long long)node_idx * M;
    for (int p = d.par_start[node_idx]; p < d.par_start[node_idx + 1]; p++) {
        int parent = d.par_node[p];
        long long at = ((long long)d.slot_start[parent] + d.par_slot[p]) * M;
        int px = d.nodes[parent] / Y % X, py = d.nodes[parent] % Y;
        for (int layer = 1; layer < M; layer++) {
            if (((layer & 1) ^ DIR) == 1 && y != py) continue;
            if (((layer & 1) ^ DIR) == 0 && x != px) continue;
            double cost = costs[layer] + wire_segment_cost(g, layer - 1, min(x, px), max(x, px), min(y, py), max(y, py));
            if (cost < INF && d.slot_cost[at + layer] == cost) atomicMin(d.slot_road + at + layer, node_idx);
        }
    }
}

__device__ void push_route(const Dag &d, int *net_routes, int room, int a, int b) {
    int at = atomicAdd(net_routes, 2);
    if (at + 1 < room) {
        net_routes[at] = a;
        net_routes[at + 1] = b;
    } else {
        atomicExch(d.failed, 1);
    }
}

// One thread per node of a depth, the root first: the node is in the route when a parent in
// the route took it for its slot; then its wire to that parent and its via stack.
extern "C" __global__ void detour_tree(Grid g, Dag d, int shift, int end_shift, int stamp) {
    const int L = g.L, X = g.X, Y = g.Y, M = L + 1;
    int node_sequence = blockIdx.x * blockDim.x + threadIdx.x + shift;
    if (node_sequence >= end_shift) return;
    int node_id = d.level[node_sequence];
    int net_id = d.net[node_id];
    int *net_routes = d.routes + (long long)d.pin_acc_num[net_id] * ROUTE_PER_PIN;
    int room = (d.pin_acc_num[net_id + 1] - d.pin_acc_num[net_id]) * ROUTE_PER_PIN;
    const int *cur_best_path = d.best + (long long)d.slot_start[node_id] * M;
    const double *costs = d.costs + (long long)node_id * M;
    int l = d.nodes[node_id] / Y / X;
    int cur_x = d.nodes[node_id] / Y % X, cur_y = d.nodes[node_id] % Y;
    if (d.par_start[node_id + 1] == d.par_start[node_id]) {
        int min_layer = 0;
        double min_cost = INF;
        for (int layer = 1; layer < M; layer++)
            if (costs[layer] < min_cost) {
                min_cost = costs[layer];
                min_layer = layer;
            }
        net_routes[0] = 1;
        if (min_layer == 0) {
            atomicExch(d.failed, 1);
            return;
        }
        d.layer_out[node_id] = min_layer;
    } else {
        int taken = -1;
        for (int p = d.par_start[node_id]; p < d.par_start[node_id + 1]; p++) {
            int par_node = d.par_node[p];
            int par_layer = d.layer_out[par_node];
            if (par_layer < 0) continue;
            int path = d.best[((long long)d.slot_start[par_node] + d.par_slot[p]) * M + par_layer];
            if (path / M != node_id) continue;
            taken = path % M;
            int px = d.nodes[par_node] / Y % X, py = d.nodes[par_node] % Y;
            if (px == cur_x && cur_y != py) {
                add_unit_demand(g, taken - 1, px, px, min(py, cur_y), max(py, cur_y), stamp);
                push_route(d, net_routes, room, IDX(taken - 1, px, min(py, cur_y)), IDX(taken - 1, px, max(py, cur_y)));
            } else if (py == cur_y && cur_x != px) {
                add_unit_demand(g, taken - 1, min(px, cur_x), max(px, cur_x), py, py, stamp);
                push_route(d, net_routes, room, IDX(taken - 1, min(px, cur_x), py), IDX(taken - 1, max(px, cur_x), py));
            }
            break;
        }
        if (taken < 0) return;
        d.layer_out[node_id] = taken;
    }
    int out = d.layer_out[node_id];
    int num_child = d.slot_start[node_id + 1] - d.slot_start[node_id];
    int minl = l + 1;
    int maxl = (l + 1) == M ? 1 : minl;
    minl = min(minl, out);
    maxl = max(maxl, out);
    for (int child_id = 0; child_id < num_child; child_id++) {
        int layer_of_child = cur_best_path[child_id * M + out] % M;
        minl = min(layer_of_child, minl);
        maxl = max(layer_of_child, maxl);
    }
    if (minl < maxl) push_route(d, net_routes, room, IDX(minl - 1, cur_x, cur_y), IDX(maxl - 1, cur_x, cur_y));
}
