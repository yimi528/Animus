package dev.animus.android.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

private sealed interface MdBlock {
    data class Code(val lang: String, val code: String) : MdBlock
    data class Heading(val level: Int, val text: String) : MdBlock
    data object Hr : MdBlock
    data class Blockquote(val lines: List<String>) : MdBlock
    data class BulletList(val items: List<String>) : MdBlock
    data class OrderedList(val items: List<String>, val start: Int) : MdBlock
    data class Table(val headers: List<String>, val rows: List<List<String>>) : MdBlock
    data class Paragraph(val lines: List<String>) : MdBlock
}

private val fenceRe = Regex("^```([^\\s`]*)\\s*$")
private val closeFenceRe = Regex("^```\\s*$")
private val hrRe = Regex("^(?:[-*_]\\s*){3,}$")
private val headingRe = Regex("^(#{1,6})\\s+(.+)$")
private val quoteRe = Regex("^\\s*>\\s?")
private val ulRe = Regex("^\\s*[-*+]\\s+")
private val olRe = Regex("^\\s*(\\d+)\\.\\s+(.+)$")
private val sepCellRe = Regex("^:?-{3,}:?$")

private fun isTableSeparator(line: String): Boolean {
    val t = line.trim()
    if (!t.contains('|')) return false
    val cells = t.removePrefix("|").removeSuffix("|").split('|').map { it.trim() }
    return cells.isNotEmpty() && cells.all { sepCellRe.matches(it) }
}

private fun splitTableRow(line: String): List<String> =
    line.trim().removePrefix("|").removeSuffix("|").split('|').map { it.trim() }

private fun parseMdBlocks(source: String): List<MdBlock> {
    val lines = source.replace("\r\n", "\n").replace("\r", "\n").split('\n')
    val blocks = mutableListOf<MdBlock>()
    var i = 0

    while (i < lines.size) {
        val line = lines[i]
        val trimmed = line.trim()
        if (trimmed.isEmpty()) {
            i++
            continue
        }

        val fence = fenceRe.matchEntire(trimmed)
        if (fence != null) {
            val lang = fence.groupValues[1]
            val codeLines = mutableListOf<String>()
            i++
            while (i < lines.size && !closeFenceRe.matches(lines[i].trim())) {
                codeLines.add(lines[i])
                i++
            }
            if (i < lines.size) i++
            blocks.add(MdBlock.Code(lang, codeLines.joinToString("\n")))
            continue
        }

        if (hrRe.matches(trimmed)) {
            blocks.add(MdBlock.Hr)
            i++
            continue
        }

        val heading = headingRe.matchEntire(trimmed)
        if (heading != null) {
            val lvl = heading.groupValues[1].length
            val text = heading.groupValues[2].replace(Regex("\\s+#+\\s*$"), "")
            blocks.add(MdBlock.Heading(lvl, text))
            i++
            continue
        }

        if (line.contains('|') && i + 1 < lines.size && isTableSeparator(lines[i + 1])) {
            val headers = splitTableRow(line)
            i += 2
            val rows = mutableListOf<List<String>>()
            while (i < lines.size && lines[i].trim().isNotEmpty() && lines[i].contains('|')) {
                rows.add(splitTableRow(lines[i]))
                i++
            }
            blocks.add(MdBlock.Table(headers, rows))
            continue
        }

        if (quoteRe.containsMatchIn(line)) {
            val qLines = mutableListOf<String>()
            while (i < lines.size && quoteRe.containsMatchIn(lines[i])) {
                qLines.add(lines[i].replaceFirst(quoteRe, ""))
                i++
            }
            blocks.add(MdBlock.Blockquote(qLines))
            continue
        }

        if (ulRe.containsMatchIn(line)) {
            val items = mutableListOf<String>()
            while (i < lines.size && ulRe.containsMatchIn(lines[i])) {
                items.add(lines[i].replaceFirst(ulRe, ""))
                i++
            }
            blocks.add(MdBlock.BulletList(items))
            continue
        }

        val olFirst = olRe.matchEntire(line)
        if (olFirst != null) {
            val start = olFirst.groupValues[1].toIntOrNull() ?: 1
            val items = mutableListOf<String>()
            while (i < lines.size) {
                val m = olRe.matchEntire(lines[i]) ?: break
                items.add(m.groupValues[2])
                i++
            }
            blocks.add(MdBlock.OrderedList(items, start))
            continue
        }

        val pLines = mutableListOf<String>()
        while (i < lines.size) {
            val cur = lines[i]
            val curTrim = cur.trim()
            if (curTrim.isEmpty()) break
            if (pLines.isNotEmpty() && (
                    curTrim.startsWith("```") ||
                        headingRe.matches(curTrim) ||
                        hrRe.matches(curTrim) ||
                        quoteRe.containsMatchIn(cur) ||
                        ulRe.containsMatchIn(cur) ||
                        olRe.matches(cur) ||
                        (cur.contains('|') && i + 1 < lines.size && isTableSeparator(lines[i + 1]))
                    )
            ) {
                break
            }
            pLines.add(cur)
            i++
        }
        blocks.add(MdBlock.Paragraph(pLines))
    }

    return blocks
}

private val inlineRe = Regex(
    "(`[^`\\n]+`)|(\\[([^\\]\\n]+)]\\(([^)\\s]+)\\))|(\\*\\*([^*\\n]+)\\*\\*)|(__([^_\\n]+)__)|(~~([^~\\n]+)~~)|(\\*([^*\\n]+)\\*)|(_([^_\\n]+)_)"
)

private fun buildInlineAnnotated(
    text: String,
    codeBg: Color,
    linkColor: Color,
): AnnotatedString = buildAnnotatedString {
    appendInline(text, codeBg, linkColor)
}

private fun AnnotatedString.Builder.appendInline(
    text: String,
    codeBg: Color,
    linkColor: Color,
) {
    var last = 0
    for (m in inlineRe.findAll(text)) {
        if (m.range.first > last) {
            append(text.substring(last, m.range.first))
        }
        when {
            m.groupValues[1].isNotEmpty() -> {
                val code = m.groupValues[1].drop(1).dropLast(1)
                pushStyle(
                    SpanStyle(
                        fontFamily = FontFamily.Monospace,
                        fontSize = 13.sp,
                        background = codeBg,
                    )
                )
                append(" $code ")
                pop()
            }
            m.groupValues[2].isNotEmpty() -> {
                val label = m.groupValues[3]
                val url = m.groupValues[4]
                if (url.startsWith("http://", true) || url.startsWith("https://", true) || url.startsWith("mailto:", true)) {
                    pushLink(
                        LinkAnnotation.Url(
                            url = url,
                            styles = TextLinkStyles(
                                style = SpanStyle(
                                    color = linkColor,
                                    textDecoration = TextDecoration.Underline,
                                )
                            ),
                        )
                    )
                    append(label)
                    pop()
                } else {
                    append(label)
                }
            }
            m.groupValues[5].isNotEmpty() || m.groupValues[7].isNotEmpty() -> {
                val inner = m.groupValues[6].ifEmpty { m.groupValues[8] }
                pushStyle(SpanStyle(fontWeight = FontWeight.SemiBold))
                appendInline(inner, codeBg, linkColor)
                pop()
            }
            m.groupValues[9].isNotEmpty() -> {
                pushStyle(SpanStyle(textDecoration = TextDecoration.LineThrough))
                appendInline(m.groupValues[10], codeBg, linkColor)
                pop()
            }
            m.groupValues[11].isNotEmpty() || m.groupValues[13].isNotEmpty() -> {
                val inner = m.groupValues[12].ifEmpty { m.groupValues[14] }
                pushStyle(SpanStyle(fontStyle = FontStyle.Italic))
                appendInline(inner, codeBg, linkColor)
                pop()
            }
        }
        last = m.range.last + 1
    }
    if (last < text.length) {
        append(text.substring(last))
    }
}

@Composable
fun MarkdownText(
    markdown: String,
    textColor: Color = AnimusPalette.TextPrimary,
    modifier: Modifier = Modifier,
) {
    val blocks = remember(markdown) { parseMdBlocks(markdown) }
    val codeBg = AnimusPalette.Bg.copy(alpha = 0.7f)
    val linkColor = AnimusPalette.Accent

    SelectionContainer {
        Column(
            modifier = modifier,
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            for (block in blocks) {
                when (block) {
                    is MdBlock.Code -> {
                        Surface(
                            shape = RoundedCornerShape(8.dp),
                            color = AnimusPalette.Bg,
                            border = BorderStroke(1.dp, AnimusPalette.Border),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Column {
                                if (block.lang.isNotBlank()) {
                                    Text(
                                        text = block.lang,
                                        fontSize = 10.sp,
                                        fontFamily = FontFamily.Monospace,
                                        color = AnimusPalette.TextSecondary,
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .background(AnimusPalette.SurfaceElevated.copy(alpha = 0.6f))
                                            .padding(horizontal = 10.dp, vertical = 4.dp),
                                    )
                                }
                                Text(
                                    text = block.code,
                                    fontSize = 12.5.sp,
                                    lineHeight = 18.sp,
                                    fontFamily = FontFamily.Monospace,
                                    color = textColor,
                                    modifier = Modifier
                                        .horizontalScroll(rememberScrollState())
                                        .padding(10.dp),
                                )
                            }
                        }
                    }

                    MdBlock.Hr -> {
                        HorizontalDivider(
                            color = AnimusPalette.Border,
                            thickness = 1.dp,
                            modifier = Modifier.padding(vertical = 2.dp),
                        )
                    }

                    is MdBlock.Heading -> {
                        val size = when (block.level) {
                            1 -> 18.sp
                            2 -> 16.5.sp
                            else -> 15.5.sp
                        }
                        Text(
                            text = buildInlineAnnotated(block.text, codeBg, linkColor),
                            color = textColor,
                            fontSize = size,
                            lineHeight = (size.value + 5f).sp,
                            fontWeight = FontWeight.Bold,
                        )
                    }

                    is MdBlock.Blockquote -> {
                        Row(modifier = Modifier.fillMaxWidth()) {
                            Box(
                                modifier = Modifier
                                    .width(3.dp)
                                    .padding(vertical = 2.dp)
                                    .background(AnimusPalette.Accent.copy(alpha = 0.6f))
                            )
                            Column(
                                modifier = Modifier.padding(start = 8.dp),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                for (l in block.lines) {
                                    Text(
                                        text = buildInlineAnnotated(l, codeBg, linkColor),
                                        color = AnimusPalette.TextSecondary,
                                        fontSize = 14.sp,
                                        lineHeight = 20.sp,
                                    )
                                }
                            }
                        }
                    }

                    is MdBlock.BulletList -> {
                        Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                            for (item in block.items) {
                                Row {
                                    Text(
                                        text = "• ",
                                        color = AnimusPalette.Accent,
                                        fontSize = 15.sp,
                                        lineHeight = 21.sp,
                                    )
                                    Text(
                                        text = buildInlineAnnotated(item, codeBg, linkColor),
                                        color = textColor,
                                        fontSize = 15.sp,
                                        lineHeight = 21.sp,
                                        modifier = Modifier.weight(1f),
                                    )
                                }
                            }
                        }
                    }

                    is MdBlock.OrderedList -> {
                        Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                            block.items.forEachIndexed { idx, item ->
                                Row {
                                    Text(
                                        text = "${block.start + idx}. ",
                                        color = AnimusPalette.Accent,
                                        fontSize = 15.sp,
                                        lineHeight = 21.sp,
                                    )
                                    Text(
                                        text = buildInlineAnnotated(item, codeBg, linkColor),
                                        color = textColor,
                                        fontSize = 15.sp,
                                        lineHeight = 21.sp,
                                        modifier = Modifier.weight(1f),
                                    )
                                }
                            }
                        }
                    }

                    is MdBlock.Table -> {
                        Surface(
                            shape = RoundedCornerShape(6.dp),
                            color = AnimusPalette.Bg.copy(alpha = 0.5f),
                            border = BorderStroke(1.dp, AnimusPalette.Border),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Column(
                                modifier = Modifier
                                    .horizontalScroll(rememberScrollState())
                                    .padding(8.dp),
                                verticalArrangement = Arrangement.spacedBy(4.dp),
                            ) {
                                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                                    for (h in block.headers) {
                                        Text(
                                            text = buildInlineAnnotated(h, codeBg, linkColor),
                                            color = textColor,
                                            fontSize = 13.sp,
                                            fontWeight = FontWeight.SemiBold,
                                        )
                                    }
                                }
                                HorizontalDivider(color = AnimusPalette.Border, thickness = 1.dp)
                                for (row in block.rows) {
                                    Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                                        for (cell in row) {
                                            Text(
                                                text = buildInlineAnnotated(cell, codeBg, linkColor),
                                                color = textColor,
                                                fontSize = 13.sp,
                                            )
                                        }
                                    }
                                }
                            }
                        }
                    }

                    is MdBlock.Paragraph -> {
                        Text(
                            text = buildInlineAnnotated(block.lines.joinToString("\n"), codeBg, linkColor),
                            color = textColor,
                            fontSize = 15.sp,
                            lineHeight = 21.sp,
                        )
                    }
                }
            }
        }
    }
}
