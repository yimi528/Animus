package dev.animus.android

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import dev.animus.android.ui.AnimusApp

class MainActivity : ComponentActivity() {
    private val viewModel: AnimusViewModel by viewModels()

    override fun onResume() {
        super.onResume()
        viewModel.resumeChat()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            AnimusApp(viewModel = viewModel)
        }
    }
}
