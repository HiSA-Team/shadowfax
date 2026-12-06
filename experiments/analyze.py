import marimo

__generated_with = "0.25.2"
app = marimo.App(width="medium")


@app.cell
def _():
    import marimo as mo
    import pandas as pd
    import numpy as np
    import matplotlib.pyplot as plt

    return mo, np, pd, plt


@app.cell
def _(mo, np, plt):
    from pathlib import Path

    # Paths resolve from this notebook, whatever directory marimo runs in.
    EXPERIMENTS = Path(mo.notebook_dir())


    def latest(suite, pattern="run-[0-9]*"):
        """Newest timestamped run directory of a suite that has results
        (named directories such as run-full are never picked)."""
        runs = sorted(p.parent for p in (EXPERIMENTS / suite).glob(f"{pattern}/results.csv"))
        assert runs, f"no {pattern}/results.csv under {EXPERIMENTS / suite}"
        return runs[-1]


    def median_iqr(frame, by, value):
        """Median with first and third quartile of `value` per group."""
        return (
            frame.groupby(by)[value]
            .quantile([0.25, 0.5, 0.75])
            .unstack()
            .rename(columns={0.25: "q1", 0.5: "median", 0.75: "q3"})
        )


    def ipc_table(frame, modes):
        """'median [q1, q3]' IPC per benchmark (rows) and mode (columns)."""
        stats = median_iqr(frame, ["benchmark", "mode"], "ipc")
        cells = stats.apply(
            lambda r: f"{r['median']:.3f} [{r['q1']:.3f}, {r['q3']:.3f}]", axis=1
        )
        return cells.unstack()[list(modes)].rename(columns=modes)


    def write_latex(table, path):
        """Write a benchmark-by-mode table as a LaTeX tabular (no jinja2 needed)."""
        rows = [
            r"\begin{tabular}{l|" + "c" * len(table.columns) + "}",
            " & " + " & ".join(table.columns) + r" \\ \hline",
            *(f"\\textbf{{{name}}} & " + " & ".join(row) + r" \\"
              for name, row in table.iterrows()),
            r"\end{tabular}",
        ]
        path.write_text("\n".join(rows) + "\n")


    def normalized_bars(frame, value, baseline, modes, title, ylabel, path,
                        figsize=None, xlabel="Benchmark", font_size=None):
        """Median of `value` normalized to the baseline mode's median per
        benchmark; error bars span the first to third quartile. `figsize` is
        the printed size in inches, so the PDF is included without scaling."""
        base = frame[frame["mode"] == baseline].groupby("benchmark")[value].median()
        normalized = frame.assign(norm=frame[value] / frame["benchmark"].map(base))
        stats = median_iqr(normalized, ["mode", "benchmark"], "norm")
        benchmarks = sorted(base.index)
        x = np.arange(len(benchmarks))
        width = 0.8 / len(modes)

        # Fonts apply only while this figure is drawn and saved.
        with plt.rc_context({"font.size": font_size} if font_size else {}):
            fig, ax = plt.subplots(
                figsize=figsize or (max(6, 0.45 * len(benchmarks)), 3.8))
            for i, (mode, label) in enumerate(modes.items()):
                rows = stats.loc[mode].reindex(benchmarks)
                ax.bar(x + (i - (len(modes) - 1) / 2) * width, rows["median"], width,
                       yerr=[rows["median"] - rows["q1"], rows["q3"] - rows["median"]],
                       capsize=2, label=label)
            ax.axhline(1.0, color="black", linestyle="--", linewidth=1)
            ax.set_xticks(x, benchmarks, rotation=45, ha="right")
            ax.set_xlabel(xlabel)
            ax.set_ylabel(ylabel)
            # Title, then the legend on its own row: bars near 1.0 fill the
            # axes, and a long title shares no line with the legend.
            ax.set_title(title, pad=2.4 * plt.rcParams["font.size"])
            ax.legend(loc="lower center", bbox_to_anchor=(0.5, 1.0),
                      ncol=len(modes), frameon=False, borderaxespad=0.2)
            ax.grid(axis="y", linestyle="--", alpha=0.4)
            ax.set_axisbelow(True)
            ax.margins(x=0.01)
            fig.tight_layout()
            fig.savefig(path)
        return fig

    return ipc_table, latest, normalized_bars, write_latex


@app.cell(hide_code=True)
def _(mo):
    mo.md("""
    # RISC-V benchmark suite (riscv-tests)

    Median IPC with first and third quartiles, bare metal (M-mode vs. VS-mode
    TVM) and under Linux (native, static TVM, idealized lazy TVM).
    """)
    return


@app.cell
def _(ipc_table, latest, pd, write_latex):
    riscv_dir = latest("riscv-tests")
    riscv = pd.read_csv(riscv_dir / "results.csv")

    bare_metal_ipc = ipc_table(
        riscv[riscv["pair"] == "bare-metal"],
        {"m-mode": "M-mode", "s-mode-tvm": "TVM (VS-mode)"},
    )
    write_latex(bare_metal_ipc, riscv_dir / "bare-metal-ipc.tex")
    bare_metal_ipc
    return riscv, riscv_dir


@app.cell
def _(ipc_table, riscv, riscv_dir, write_latex):
    linux_ipc = ipc_table(
        riscv[riscv["pair"] == "linux"],
        {
            "linux-native": "Linux (native)",
            "linux-tvm-static": "Linux TVM (static)",
            "linux-tvm-lazy": "Linux TVM (idealized lazy)",
        },
    )
    write_latex(linux_ipc, riscv_dir / "linux-ipc.tex")
    linux_ipc
    return


@app.cell
def _(latest, pd):
    # CoreMark score (iterations/s, higher is better): median [q1, q3] over
    # runs, and the median relative to the pair's baseline (first mode).
    coremark_dir = latest("coremark")
    _coremark = pd.read_csv(coremark_dir / "results.csv")
    assert (_coremark["verification_status"] == 0).all(), "CoreMark validation failed"

    _pairs = {
        "bare-metal": ("Bare metal", {"m-mode": "M-mode", "s-mode-tvm": "TVM (VS-mode)"}),
        "linux": ("Linux", {"linux-native": "Native", "linux-tvm": "TVM"}),
    }
    _stats = (
        _coremark.groupby(["pair", "mode"])["iterations_per_second"]
        .quantile([0.25, 0.5, 0.75])
        .unstack()
    )

    _rows = []
    _lines = [
        r"\begin{tabular}{llcc}",
        r"\hline",
        r"\textbf{Setup} & \textbf{Mode} & \textbf{Iterations/s} & \textbf{Relative} \\ \hline",
    ]
    for _pair, (_setup, _modes) in _pairs.items():
        _base = _stats.loc[(_pair, next(iter(_modes))), 0.5]
        for _mode, _label in _modes.items():
            _q1, _med, _q3 = _stats.loc[(_pair, _mode), [0.25, 0.5, 0.75]]
            _rows.append((_setup, _label, _med, _q1, _q3, _med / _base))
            _lines.append(
                f"{_setup} & {_label} & {_med:.1f} [{_q1:.1f}, {_q3:.1f}]"
                f" & {_med / _base:.3f} \\\\"
            )
        _lines.append(r"\hline")
    _lines.append(r"\end{tabular}")
    (coremark_dir / "coremark.tex").write_text("\n".join(_lines) + "\n")
    pd.DataFrame(_rows, columns=["setup", "mode", "median", "q1", "q3", "relative"])
    return


@app.cell
def _(latest, normalized_bars, pd):
    embench_dir = latest("embench")
    normalized_bars(
        pd.read_csv(embench_dir / "results.csv"),
        value="cycles",
        baseline="m-mode",
        modes={"m-mode": "M-mode", "s-mode": "VS-mode"},
        title="Embench benchmarks",
        ylabel="Normalized cycles (median)",
        path=embench_dir / "embench.pdf",
        # Two-column figure at \textwidth, drawn 1:1 (8 pt text).
        figsize=(7.0, 2.7),
        xlabel=None,
        font_size=8,
    )
    return


@app.cell
def _(latest, normalized_bars, pd):
    rv8_dir = latest("rv8")
    normalized_bars(
        pd.read_csv(rv8_dir / "results.csv"),
        value="real_seconds",
        baseline="native",
        modes={"native": "native", "tvm": "tvm"},
        title="RV8 benchmarks: native Linux vs. TVM Linux",
        ylabel="Normalized runtime (native = 1.0)",
        path=rv8_dir / "rv8.pdf",
    )
    return


@app.cell
def _(latest, pd):
    sweep = latest("tvm-launch-latency", "sweep-[0-9]*")
    latency = pd.read_csv(sweep / "results.csv")
    latency["guest_mib"] = latency["guest_ram_size"] // 2**20
    latency["seconds"] = latency["time_ticks"] / 10_000_000  # 10 MHz time CSR

    # Two-sided 95% Student t for n - 1 degrees of freedom, where n is the
    # number of runs, the same for every guest size.
    _runs = latency.groupby("guest_mib")["seq"].nunique().unique()
    assert len(_runs) == 1, f"uneven run counts per guest size: {_runs}"
    T95 = {10: 2.262, 30: 2.045}[int(_runs[0])]


    def mean_ci(frame, by):
        stats = frame.groupby(by)["seconds"].agg(["mean", "sem"])
        stats["ci"] = T95 * stats["sem"]
        return stats.reset_index()


    def mib_axis(ax, sizes):
        ax.set_xscale("log", base=2)
        ax.set_xticks(sizes, labels=sizes)
        ax.minorticks_off()
        ax.set_xlabel("Guest memory [MiB]")
        ax.grid(which="major", linestyle="--", alpha=0.4)

    return latency, mean_ci, mib_axis, sweep


@app.cell
def _(latency, mean_ci, mib_axis, plt, sweep):
    from matplotlib.ticker import FormatStrFormatter, LogLocator, NullLocator

    _creation = mean_ci(latency[latency["kind"] == "tvm_startup"], "guest_mib")

    _fig, _ax = plt.subplots(figsize=(6, 3.5))
    _ax.errorbar("guest_mib", "mean", yerr="ci", data=_creation, marker="o", capsize=3)
    _ax.set_yscale("log")
    _ax.yaxis.set_major_locator(LogLocator(subs=(1, 2, 5)))
    _ax.yaxis.set_major_formatter(FormatStrFormatter("%g"))
    _ax.yaxis.set_minor_locator(NullLocator())
    mib_axis(_ax, _creation["guest_mib"])
    _ax.set_ylabel("Mean creation time [s]")
    _ax.set_title("TVM creation latency vs. guest size")
    _fig.tight_layout()
    _fig.savefig(sweep / "creation-latency.pdf")
    _fig
    return


@app.cell
def _(latency, mean_ci, mib_axis, plt, sweep):
    # ADD_MEASURED_PAGES runs once per 2 MiB chunk: total each operation per TVM.
    _per_tvm = (
        latency[latency["kind"] == "covh"]
        .groupby(["seq", "operation", "guest_mib"], as_index=False)["seconds"]
        .sum()
    )
    _ops = mean_ci(_per_tvm, ["operation", "guest_mib"])

    _fig, _ax = plt.subplots(figsize=(6, 4))
    for _op, _rows in _ops.groupby("operation"):
        _ax.errorbar("guest_mib", "mean", yerr="ci", data=_rows, marker="o",
                     markersize=4, capsize=3, label=_op)
    _ax.set_yscale("log")
    mib_axis(_ax, sorted(_ops["guest_mib"].unique()))
    _ax.set_ylabel("Mean time per TVM [s]")
    _ax.set_title("CoVE-H operation latency vs. guest size")
    _ax.legend(title="Operation", loc="upper center", bbox_to_anchor=(0.5, -0.2),
               ncol=3, fontsize="small")
    _fig.savefig(sweep / "operation-latency.pdf", bbox_inches="tight")
    _fig
    return


@app.cell
def _(latest, pd):
    # CONVERT_PAGES zeroing: the zeroize crate vs. Zicboz (cbo.zero), both
    # with Zicbom, median over runs (scripts/run-zeroize-cost.sh).
    zeroize_dir = latest("convert-zeroize-cost")
    _zeroize = pd.read_csv(zeroize_dir / "results.csv")
    _zeroize["ms"] = _zeroize["time_ticks"] / 10_000  # 10 MHz time CSR
    zeroize_ms = (
        _zeroize.groupby(["guest_ram_size", "variant"])["ms"].median().unstack()
    )


    def _size(bytes_):
        mib = bytes_ // 2**20
        return f"{mib // 1024}\\,GiB" if mib >= 1024 else f"{mib}\\,MiB"


    _lines = [
        r"\begin{tabular}{rrrr}",
        r"\hline",
        r"\textbf{Size} & \textbf{\texttt{zeroize} [ms]} & \textbf{\texttt{Zicboz} [ms]}"
        r" & \textbf{Speedup} \\ \hline",
    ]
    for _bytes, _row in zeroize_ms.iterrows():
        _plain, _cbo = _row["zeroize+zicbom"], _row["zicboz+zicbom"]
        _lines.append(
            f"{_size(_bytes)} & {_plain:.1f} & {_cbo:.1f} & {_plain / _cbo:.2f}$\\times$ \\\\"
        )
    _lines += [r"\hline", r"\end{tabular}"]
    (zeroize_dir / "zeroize.tex").write_text("\n".join(_lines) + "\n")
    zeroize_ms.assign(speedup=zeroize_ms["zeroize+zicbom"] / zeroize_ms["zicboz+zicbom"])
    return


@app.cell(hide_code=True)
def _(mo):
    mo.md(r"""
    # Full lifecycle
    """)
    return


@app.cell
def _(np, pd, plt):
    # End-to-end lifecycle (scripts/run-linux-tvm-lifecycle.sh): one stacked bar
    # per mode, median seconds per phase. The workload (load, compress, hash)
    # has one colour in both modes; TVM-only phases get their own.
    LIFECYCLE_SEGMENTS = {  # phase: (label, colour), in timeline order
        "create": ("Creation", "#4c72b0"),
        "boot": ("Boot", "#8c8c8c"),
        "attest": ("Attestation", "#dd8452"),
        "decrypt": ("Decryption", "#c44e52"),
        "workload": ("Workload", "#55a868"),
        "other": ("Init scripts", "#d9d9d9"),
        "terminate": ("Termination", "#8172b3"),
        "destroy": ("Destruction", "#937860"),
        "reclaim": ("Reclamation", "#da8bc3"),
    }
    LIFECYCLE_MODES = {"native": "Native Linux", "tvm": "Linux TVM"}

    # Phase: (start event, end event) per mode, from the TIMELINE events the
    # host launcher, attestation-client and dummy-workload print. `reset` is
    # tick 0: the time CSR counts from machine reset.
    _common = {
        "workload": ("workload_start", "workload_end"),
        "load": ("workload_start", "payload_loaded"),
        "hash": ("compress_end", "hash_end"),
    }
    LIFECYCLE_PHASES = {
        "native": _common | {
            "boot": ("reset", "guest_userspace"),
            "compress": ("payload_loaded", "compress_end"),
            "total": ("reset", "guest_poweroff"),
        },
        "tvm": _common | {
            "create": ("create_start", "create_end"),
            "boot": ("run_start", "guest_userspace"),
            "attest": ("attest_start", "attest_end"),
            "decrypt": ("payload_loaded", "decrypt_end"),
            "compress": ("decrypt_end", "compress_end"),
            "terminate": ("guest_poweroff", "run_end"),
            "destroy": ("run_end", "destroy_end"),
            "reclaim": ("destroy_end", "reclaim_end"),
            "total": ("create_start", "reclaim_end"),
        },
    }


    def lifecycle_phases(events):
        """Seconds per mode, payload size, run and phase, from the recorded
        TIMELINE events (scripts/run-linux-tvm-lifecycle.sh)."""
        ticks = events.pivot_table(index=["mode", "payload_mib", "run"], columns="event",
                                   values="ticks", aggfunc="first")
        ticks["reset"] = 0
        rows = []
        for (mode, mib, run), t in ticks.iterrows():
            for phase, (start, end) in LIFECYCLE_PHASES[mode].items():
                rows.append((mode, mib, run, phase, (t[end] - t[start]) / 10_000_000))
        return pd.DataFrame(rows, columns=["mode", "payload_mib", "run", "phase", "seconds"])


    def lifecycle_segments(results):
        """Median seconds per mode (rows) and plot segment (columns). The
        workload segment excludes decryption, and `other` is what the total
        holds beyond the named phases (init scripts, process start)."""
        med = results.groupby(["mode", "phase"])["seconds"].median().unstack()
        seg = pd.DataFrame(index=med.index)
        for phase in LIFECYCLE_SEGMENTS:
            if phase in med:
                seg[phase] = med[phase]
        seg = seg.fillna(0.0)
        seg["workload"] -= seg.get("decrypt", 0.0)
        seg["other"] = (med["total"] - seg.drop(columns="other", errors="ignore").sum(axis=1)).clip(lower=0)
        return seg[[p for p in LIFECYCLE_SEGMENTS if p in seg]], med["total"]


    def lifecycle_plot(results, path):
        seg, total = lifecycle_segments(results)
        modes = [m for m in LIFECYCLE_MODES if m in seg.index]
        y = np.arange(len(modes))[::-1]
        left = np.zeros(len(modes))

        fig, ax = plt.subplots(figsize=(6, 3.5))
        for phase, (label, colour) in LIFECYCLE_SEGMENTS.items():
            if phase not in seg:
                continue
            widths = seg.loc[modes, phase].to_numpy()
            ax.barh(y, widths, left=left, color=colour, edgecolor="white", height=0.6, label=label)
            for yi, start, width, mode in zip(y, left, widths, modes):
                share = width / total[mode]
                if share >= 0.07:  # label segments wide enough to hold it
                    ax.text(start + width / 2, yi, f"{width:.1f} s\n{share:.0%}",
                            ha="center", va="center", fontsize="small")
            left += widths
        for yi, end in zip(y, left):
            ax.text(end + 0.2, yi, f"{end:.1f} s", va="center", fontweight="bold")
        ax.set_yticks(y, [LIFECYCLE_MODES[m] for m in modes], rotation=90, va="center")
        ax.set_xlabel("Median time [s]")
        ax.set_xlim(0, left.max() * 1.15)
        ax.grid(axis="x", linestyle="--", alpha=0.4)
        ax.set_axisbelow(True)
        ax.set_title(f"Linux TVM lifecycle, {results['payload_mib'].iloc[0]} MiB payload")
        ax.legend(loc="upper center", bbox_to_anchor=(0.5, -0.2), ncol=3, frameon=False)
        fig.savefig(path, bbox_inches="tight")
        return fig

    return lifecycle_phases, lifecycle_plot, lifecycle_segments


@app.cell
def _(latest, lifecycle_phases, lifecycle_plot, lifecycle_segments, pd):
    # The figure shows one payload size; the table below covers the sweep.
    LIFECYCLE_PLOT_MIB = 16
    lifecycle_dir = latest("linux-tvm-lifecycle")
    lifecycle = lifecycle_phases(pd.read_csv(lifecycle_dir / "results.csv"))
    _plotted = lifecycle[lifecycle["payload_mib"] == LIFECYCLE_PLOT_MIB]
    assert not _plotted.empty, f"no {LIFECYCLE_PLOT_MIB} MiB payload in {lifecycle_dir}"
    lifecycle_plot(_plotted, lifecycle_dir / "lifecycle.pdf")
    lifecycle_segments(_plotted)[0].round(3)
    return lifecycle, lifecycle_dir


@app.cell
def _(lifecycle, lifecycle_dir, lifecycle_segments, pd):
    # Median seconds per phase and payload size, both modes. Teardown is
    # termination + destruction + reclamation; totals also hold the init
    # scripts, so the phase columns do not add up to them exactly.
    _rows = {}
    for _mib, _results in lifecycle.groupby("payload_mib"):
        _seg, _total = lifecycle_segments(_results)
        _n, _t = _seg.loc["native"], _seg.loc["tvm"]
        _rows[_mib] = {
            "native_boot": _n["boot"],
            "native_workload": _n["workload"],
            "native_total": _total["native"],
            "create": _t["create"],
            "boot": _t["boot"],
            "attest": _t["attest"],
            "decrypt": _t["decrypt"],
            "workload": _t["workload"],
            "teardown": _t["terminate"] + _t["destroy"] + _t["reclaim"],
            "tvm_total": _total["tvm"],
            "slowdown": _total["tvm"] / _total["native"],
        }
    lifecycle_table = pd.DataFrame.from_dict(_rows, orient="index").rename_axis("payload_mib")

    # Transposed for a single column: one row per phase, one column per
    # payload size. Each phase cell is "seconds (share of its mode's total)".
    _sizes = list(lifecycle_table.index)
    _t = lifecycle_table


    def _row(label, cells):
        return f"{label} & " + " & ".join(cells) + r" \\"


    def _section(name):
        return f"\\multicolumn{{{len(_sizes) + 1}}}{{l}}{{\\textit{{{name}}}}} \\\\"


    def _share(phase, total):
        return [f"{_t.at[m, phase]:.2f} ({100 * _t.at[m, phase] / _t.at[m, total]:.0f}\\%)"
                for m in _sizes]


    _lines = [
        r"\begin{tabular}{l" + "r" * len(_sizes) + "}",
        r"\hline",
        _row(r"\textbf{Phase [s]}", [f"\\textbf{{{m}\\,MiB}}" for m in _sizes]) + r" \hline",
        _section("Linux TVM"),
        _row("Create", _share("create", "tvm_total")),
        _row("Boot", _share("boot", "tvm_total")),
        _row("Attest", _share("attest", "tvm_total")),
        _row("Decrypt", _share("decrypt", "tvm_total")),
        _row("Workload", _share("workload", "tvm_total")),
        _row("Teardown", _share("teardown", "tvm_total")),
        _row(r"\textbf{Total}", [f"\\textbf{{{_t.at[m, 'tvm_total']:.2f}}}" for m in _sizes]) + r" \hline",
        _section("Native Linux"),
        _row("Boot", _share("native_boot", "native_total")),
        _row("Workload", _share("native_workload", "native_total")),
        _row(r"\textbf{Total}", [f"\\textbf{{{_t.at[m, 'native_total']:.2f}}}" for m in _sizes]) + r" \hline",
        _row(r"\textbf{Slowdown}", [f"{_t.at[m, 'slowdown']:.2f}$\\times$" for m in _sizes]),
        r"\hline",
        r"\end{tabular}",
    ]
    (lifecycle_dir / "lifecycle.tex").write_text("\n".join(_lines) + "\n")
    lifecycle_table.round(3)
    return


@app.cell
def _(lifecycle, lifecycle_dir, plt):
    # Total lifecycle latency against payload size: median with first and
    # third quartiles per mode, and the TVM slowdown above each TVM point.
    _totals = (
        lifecycle[lifecycle["phase"] == "total"]
        .groupby(["mode", "payload_mib"])["seconds"]
        .quantile([0.25, 0.5, 0.75])
        .unstack()
    )
    _sizes = sorted(lifecycle["payload_mib"].unique())

    _fig, _ax = plt.subplots(figsize=(6, 3.5))
    for _mode, _label, _marker in [("native", "Native Linux", "s"), ("tvm", "Linux TVM", "o")]:
        _s = _totals.loc[_mode].reindex(_sizes)
        _ax.errorbar(_sizes, _s[0.5], yerr=[_s[0.5] - _s[0.25], _s[0.75] - _s[0.5]],
                     marker=_marker, capsize=3, label=_label)
    for _mib in _sizes:
        _tvm, _native = _totals.loc[("tvm", _mib), 0.5], _totals.loc[("native", _mib), 0.5]
        _ax.annotate(f"{_tvm / _native:.1f}$\\times$", (_mib, _tvm), textcoords="offset points",
                     xytext=(0, 6), ha="center")
    _ax.set_xscale("log", base=2)
    _ax.set_xticks(_sizes, labels=_sizes)
    _ax.minorticks_off()
    _ax.set_ylim(0, _totals[0.75].max() * 1.15)  # room for the slowdown labels
    _ax.set_xlabel("Payload [MiB]")
    _ax.set_ylabel("Median end-to-end time [s]")
    _ax.set_title("End-to-end latency vs. payload size")
    _ax.grid(linestyle="--", alpha=0.4)
    _ax.legend()
    _fig.tight_layout()
    _fig.savefig(lifecycle_dir / "lifecycle-latency.pdf")
    _fig
    return


@app.cell
def _(latest, mo, pd):
    # Attestation latency per protocol step, X25519 against ML-KEM-768
    # (scripts/run-attestation-latency.sh): median milliseconds over runs.
    ATTEST_STEPS = {  # step: (start event, end event), printed by attestation-client
        "hello": ("attest_start", "attest_nonce"),  # process start, Hello -> Nonce
        "keygen": ("attest_nonce", "attest_keygen"),  # session key pair
        "evidence": ("attest_keygen", "attest_evidence"),  # TSM, through configfs-tsm
        "send": ("attest_evidence", "attest_sent"),  # evidence and key to the verifier
        "reply": ("attest_sent", "attest_reply"),  # appraisal, sealing, reply
        "unseal": ("attest_reply", "attest_unsealed"),  # open the sealed secret
        "total": ("attest_start", "attest_end"),
    }
    attestation_dir = latest("attestation-latency")
    _ticks = pd.read_csv(attestation_dir / "results.csv").pivot_table(
        index=["algorithm", "run"], columns="event", values="ticks", aggfunc="first")
    _ms = pd.DataFrame({step: (_ticks[end] - _ticks[start]) / 10_000
                        for step, (start, end) in ATTEST_STEPS.items()})
    attestation_ms = _ms.groupby("algorithm").median().T[["x25519", "mlkem"]]
    attestation_ms["mlkem - x25519"] = attestation_ms["mlkem"] - attestation_ms["x25519"]
    attestation_ms["mlkem / x25519"] = attestation_ms["mlkem"] / attestation_ms["x25519"]
    # Bytes on the wire: evidence, TVM public key, verifier key share, sealed secret.
    _sizes = pd.read_csv(attestation_dir / "sizes.csv").set_index("algorithm")
    mo.vstack([attestation_ms.round(2), _sizes])
    return


@app.cell
def _():
    return


if __name__ == "__main__":
    app.run()
